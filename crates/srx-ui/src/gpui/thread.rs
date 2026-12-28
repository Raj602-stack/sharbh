//! `ThreadFirst` Mission-Control stage rendering typed `ThreadCard`s and live artifacts
//! (`design/workbench.md` Wave 2 Phase 7).

use crate::antigravity::{ThreadCard, format_short_change_id};
use crate::gpui::assets::icon;
use crate::gpui::tokens::{
    chrome_border_ref, morph_card_radius_px, morph_chip_radius_px, morph_chrome_bg_palette,
    pane_border_ref, rgba8, zone1_accent_border_ref,
};
use crate::gpui_app::{InputTarget, SharbhDesktopView};
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use srx_kit::{ChatMode, ThreadCardKind, WorkspaceMode};

fn card_kind_meta(kind: ThreadCardKind) -> (&'static str, &'static str) {
    match kind {
        ThreadCardKind::Prompt => ("PROMPT", "command"),
        ThreadCardKind::ToolCall => ("TOOL", "play"),
        ThreadCardKind::CommandBlock => ("CMD", "terminal"),
        ThreadCardKind::DiffSummary => ("DIFF", "diff"),
        ThreadCardKind::Approval => ("APPROVAL", "shield"),
        ThreadCardKind::Handoff => ("HANDOFF", "sharbh-checkpoint"),
    }
}

/// Renders the calm `ThreadFirst` Mission-Control stage backed by live `srxd` state.
pub fn render_thread_stage(
    view: &SharbhDesktopView,
    cx: &mut Context<'_, SharbhDesktopView>,
) -> impl IntoElement {
    let theme_id = view.shell.theme_ref();
    let spec = view.shell.active_palette();
    let spec = &spec;
    let chrome = spec.chrome();
    let border = chrome_border_ref(theme_id, chrome);
    let intent = view.shell.active_effect_intent();
    let card_r = morph_card_radius_px(intent);
    let chip_r = morph_chip_radius_px(intent);
    let dm = view.effective_density_metrics();
    let pad = dm.card_pad_px as f32;
    let gap = dm.section_gap_px as f32;
    let item_gap = dm.item_gap_px as f32;
    let row_px = dm.row_px as f32;
    let row_py = dm.row_py as f32;
    let kiosk = view.shell.is_kiosk_tv();
    let live = view.shell.live_state();
    let pending = live
        .pending_approval_count
        .saturating_add(live.open_gate_count);
    let branch = view
        .selected_worktree
        .as_deref()
        .and_then(|id| live.worktrees.iter().find(|w| w.id == id))
        .map(|w| w.branch.as_str())
        .unwrap_or("main");
    let hunks_count = view.shell.diff_review.hunks.len();
    let runs_count = live.runs.len();
    let open_tabs_count = view.open_tabs.len();
    let active_session = view.selected_session.is_some();

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .p(px(pad))
        .rounded(px(card_r))
        .bg(rgba8(chrome.bg_elevated))
        .border_1()
        .border_color(rgba8(border))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(icon("sharbh-mono", 16.0, chrome.accent_primary))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba8(chrome.fg_primary))
                        .child("Mission Control"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .rounded(px(chip_r))
                        .bg(rgba8(chrome.bg_recessed))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgba8(chrome.fg_secondary))
                        .child(icon("git-branch", 12.0, chrome.fg_muted))
                        .child(branch.to_owned()),
                )
                .when_some(
                    live.quota_summary.as_ref().and_then(|q| {
                        q.active_account_fp.as_deref().map(|fp| {
                            let prov = q.active_provider.as_deref().unwrap_or("llm");
                            format!("{prov} · {fp}")
                        })
                    }),
                    |el, anchor_label| {
                        el.child(
                            div()
                                .id("thread-active-account-chip")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py_1()
                                .rounded(px(chip_r))
                                .bg(rgba8(chrome.bg_recessed))
                                .border_1()
                                .border_color(rgba8(border))
                                .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgba8(chrome.fg_secondary))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_quota_popover();
                                    cx.notify();
                                }))
                                .child(anchor_label),
                        )
                    },
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgba8(chrome.fg_muted))
                        .child(format!(
                            "{runs_count} runs · {hunks_count} hunks · {pending} pending"
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(item_gap))
                .child(
                    div()
                        .id("thread-btn-refresh-diff")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px(px(row_px))
                        .py(px(row_py))
                        .rounded(px(chip_r))
                        .bg(rgba8(chrome.bg_recessed))
                        .border_1()
                        .border_color(rgba8(border))
                        .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                        .text_xs()
                        .text_color(rgba8(chrome.fg_secondary))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let res = this
                                .load_selected_worktree_diff_via_daemon(false)
                                .map(|_| ());
                            this.apply_action_status(res);
                            cx.notify();
                        }))
                        .child(icon("diff", 12.0, chrome.fg_muted))
                        .child("Refresh Diff"),
                )
                .when(!kiosk, |el| {
                    el.child(
                        div()
                            .id("thread-btn-new-run")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.accent_primary))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba8(chrome.accent_on_primary))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.start_run(None).map(|_| ());
                                this.apply_action_status(res);
                                cx.notify();
                            }))
                            .child(icon("play", 11.0, chrome.accent_on_primary))
                            .child("New Run"),
                    )
                })
                .when(!kiosk, |el| {
                    el.child(
                        div()
                            .id("thread-btn-ide-view")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_recessed))
                            .border_1()
                            .border_color(rgba8(border))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba8(chrome.accent_primary))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_workspace_mode(WorkspaceMode::IdeFull);
                                cx.notify();
                            }))
                            .child(icon("code", 12.0, chrome.accent_primary))
                            .child("IDE View"),
                    )
                }),
        );

    let mut feed = div().flex().flex_col().gap(px(gap));
    const MAX_VISIBLE_THREAD_CARDS: usize = 80;
    let total_cards = view.oc.thread_cards.len();
    let skip_cards = total_cards.saturating_sub(MAX_VISIBLE_THREAD_CARDS);
    if skip_cards > 0 {
        feed = feed.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(rgba8(chrome.fg_muted))
                .child(format!(
                    "Showing latest {MAX_VISIBLE_THREAD_CARDS} of {total_cards} thread turns"
                )),
        );
    }
    for card in view.oc.thread_cards.iter().skip(skip_cards) {
        feed = feed.child(render_thread_card(view, card, pad, cx));
    }

    let artifacts_strip = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(
            div()
                .id("thread-art-tabs")
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(px(chip_r))
                .bg(rgba8(chrome.bg_elevated))
                .border_1()
                .border_color(rgba8(border))
                .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                .text_xs()
                .text_color(rgba8(chrome.fg_secondary))
                .when(!kiosk, |el| {
                    el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                        this.set_workspace_mode(WorkspaceMode::IdeFull);
                        cx.notify();
                    }))
                })
                .child(icon("code", 12.0, chrome.fg_muted))
                .child(format!("{open_tabs_count} open tabs")),
        )
        .child(
            div()
                .id("thread-art-diff")
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(px(chip_r))
                .bg(rgba8(chrome.bg_elevated))
                .border_1()
                .border_color(rgba8(border))
                .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                .text_xs()
                .text_color(rgba8(chrome.fg_secondary))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_inspector(Some(srx_kit::ToolId::Review));
                    cx.notify();
                }))
                .child(icon("diff", 12.0, chrome.fg_muted))
                .child(format!("{hunks_count} diff hunks")),
        )
        .child(
            div()
                .id("thread-art-pty")
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(px(chip_r))
                .bg(rgba8(chrome.bg_elevated))
                .border_1()
                .border_color(rgba8(border))
                .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                .text_xs()
                .text_color(rgba8(chrome.fg_secondary))
                .when(!kiosk, |el| {
                    el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                        this.set_workspace_mode(WorkspaceMode::IdeFull);
                        cx.notify();
                    }))
                })
                .child(icon("terminal", 12.0, chrome.fg_muted))
                .child(if active_session {
                    "Terminal active"
                } else {
                    "No terminal"
                }),
        );

    let mode_label = match view.oc.chat_composer.active_mode {
        ChatMode::Agent => "Agent",
        ChatMode::Plan => "Plan",
        ChatMode::Fast => "Fast",
    };
    let composer_focused = view.active_input == InputTarget::ChatComposer;
    let composer_display = if composer_focused {
        view.ime_state
            .display_with_preedit(&view.oc.chat_composer.input)
    } else {
        view.oc.chat_composer.input.clone()
    };
    let composer_text = if composer_display.is_empty() {
        "Write a prompt, /plan, /fast, or /btw ...".to_owned()
    } else if composer_focused {
        format!("{composer_display}|")
    } else {
        composer_display
    };

    let open_comments = view.zed_delta.open_comments_for_active_thread();
    let mut delta_comments_box = div().flex().flex_col().gap_1();
    for c in open_comments.iter().take(4) {
        let cid = c.id;
        delta_comments_box = delta_comments_box.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(card_r.min(10.0)))
                .bg(rgba8(chrome.bg_elevated))
                .border_1()
                .border_color(rgba8(border))
                .text_xs()
                .child(div().text_color(rgba8(chrome.fg_secondary)).child(format!(
                    "{}:{} · {}: {}",
                    c.file_path, c.line_1based, c.author, c.body
                )))
                .when(!kiosk, |el| {
                    el.child(
                        div()
                            .id(SharedString::from(format!("delta-resolve-{cid}")))
                            .px_1()
                            .rounded(px(chip_r))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .text_color(rgba8(chrome.accent_primary))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let res = this.resolve_delta_comment(cid, true);
                                this.apply_action_status(res);
                                cx.notify();
                            }))
                            .child("Resolve"),
                    )
                }),
        );
    }

    let delta_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(chip_r))
        .bg(morph_chrome_bg_palette(spec, intent))
        .border_1()
        .border_color(rgba8(zone1_accent_border_ref(theme_id, chrome, intent)))
        .text_xs()
        .child(
            div()
                .text_color(rgba8(chrome.fg_secondary))
                .child(thread_header_badge(
                    view.zed_collab.peers().len(),
                    view.zed_collab.in_call,
                    view.zed_collab.active_room_id.as_deref(),
                    &view.zed_delta.active_worktree_id,
                    view.zed_delta.ops().len(),
                    open_comments.len(),
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .when(!kiosk, |el| {
                    el.child(
                        div()
                            .id("delta-btn-fork")
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_elevated))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .text_color(rgba8(chrome.fg_secondary))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.execute_palette_action("delta: fork worktree");
                                this.apply_action_status(res);
                                cx.notify();
                            }))
                            .child("Fork Worktree"),
                    )
                    .child(
                        div()
                            .id("delta-btn-switch")
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_elevated))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .text_color(rgba8(chrome.fg_secondary))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.execute_palette_action("delta: switch worktree");
                                this.apply_action_status(res);
                                cx.notify();
                            }))
                            .child("Switch"),
                    )
                    .child(
                        div()
                            .id("delta-btn-rewind")
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_elevated))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .text_color(rgba8(chrome.fg_secondary))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.execute_palette_action("delta: rewind worktree");
                                this.apply_action_status(res);
                                cx.notify();
                            }))
                            .child("Rewind"),
                    )
                })
                .child(
                    div()
                        .id("delta-btn-blame")
                        .px_2()
                        .py_1()
                        .rounded(px(chip_r))
                        .bg(rgba8(chrome.bg_elevated))
                        .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                        .text_color(rgba8(chrome.fg_secondary))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let res = this.execute_palette_action("delta: inspect blame");
                            this.apply_action_status(res);
                            cx.notify();
                        }))
                        .child("Agent Blame"),
                )
                .when(!kiosk, |el| {
                    el.child(
                        div()
                            .id("delta-btn-share")
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_elevated))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .text_color(rgba8(chrome.fg_secondary))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.execute_palette_action("delta: share thread link");
                                this.apply_action_status(res);
                                cx.notify();
                            }))
                            .child("Share Link"),
                    )
                    .child(
                        div()
                            .id("delta-btn-preview")
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_elevated))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .text_color(rgba8(if view.zed_delta.embedded_preview_open {
                                chrome.accent_primary
                            } else {
                                chrome.fg_secondary
                            }))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let res = this.execute_palette_action("delta: toggle preview");
                                this.apply_action_status(res);
                                cx.notify();
                            }))
                            .child("Preview"),
                    )
                }),
        );

    let blocked_banner = (pending > 0).then(|| {
        let cap = crate::gpui::tokens::cedar_capsule_palette(spec);
        let binding_line = live
            .approvals
            .iter()
            .find(|a| a.status == "pending")
            .map(crate::daemon::format_approval_binding);
        div()
            .id("thread-blocked-approval-banner")
            .debug_selector(|| "thread-blocked-approval-banner".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .p(px(pad))
            .rounded(px(card_r))
            .bg(rgba8(cap.bg()))
            .border_1()
            .border_color(rgba8(cap.border()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba8(cap.fg()))
                            .child(icon("shield", 13.0, cap.fg()))
                            .child(format!(
                                "Thread waiting on {pending} approval(s) — Review with Alt+A"
                            )),
                    )
                    .when_some(binding_line, |el, line| {
                        el.child(div().text_xs().text_color(rgba8(cap.fg())).child(line))
                    }),
            )
            .when(!kiosk, |el| {
                el.child(
                    div()
                        .id("thread-btn-review-approvals")
                        .px_2()
                        .py_1()
                        .rounded(px(chip_r))
                        .bg(rgba8(cap.fg()))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba8(cap.bg()))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_approval_capsule();
                            cx.notify();
                        }))
                        .child("Review (Alt+A)"),
                )
            })
    });

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .gap(px(gap))
        .child(header)
        .when_some(blocked_banner, |el, banner| el.child(banner))
        .child(delta_bar)
        .when(!open_comments.is_empty(), |el| el.child(delta_comments_box))
        .child(artifacts_strip)
        .when_some(
            view.rotation_notice.as_ref().filter(|n| !n.dismissed),
            |el, notice| {
                let msg = format!(
                    "Rotated {} ({}) -> {} ({}) · {}",
                    notice.from_label,
                    notice.from_account_fp,
                    notice.to_label,
                    notice.to_account_fp,
                    notice.trigger
                );
                el.child(
                    div()
                        .id("thread-rotation-divider")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .p_2()
                        .rounded(px(card_r))
                        .bg(rgba8(chrome.bg_elevated))
                        .border_1()
                        .border_color(rgba8(chrome.status_warn))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgba8(chrome.status_warn))
                                        .child(msg),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgba8(chrome.fg_muted))
                                        .child("KV prompt cache rebuilds on next turn"),
                                ),
                        )
                        .when(!kiosk, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id("btn-rotation-pin-back")
                                            .px_2()
                                            .py_1()
                                            .rounded(px(chip_r))
                                            .bg(rgba8(chrome.accent_primary))
                                            .text_xs()
                                            .text_color(rgba8(chrome.accent_on_primary))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.pin_back_rotated_account();
                                                cx.notify();
                                            }))
                                            .child("Pin Back"),
                                    )
                                    .child(
                                        div()
                                            .id("btn-rotation-pause")
                                            .px_2()
                                            .py_1()
                                            .rounded(px(chip_r))
                                            .bg(rgba8(chrome.bg_recessed))
                                            .border_1()
                                            .border_color(rgba8(border))
                                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                                            .text_xs()
                                            .text_color(rgba8(chrome.fg_primary))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.pause_rotated_account();
                                                cx.notify();
                                            }))
                                            .child("Pause"),
                                    )
                                    .child(
                                        div()
                                            .id("btn-rotation-dismiss")
                                            .px_1()
                                            .py_1()
                                            .rounded(px(chip_r))
                                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.dismiss_rotation_notice();
                                                cx.notify();
                                            }))
                                            .child(icon("x", 12.0, chrome.fg_muted)),
                                    ),
                            )
                        }),
                )
            },
        )
        .child(
            div()
                .id("thread-feed-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&view.thread_scroll)
                .child(feed),
        )
        .when(view.turn_zero_starter_chips_visible() && !kiosk, |el| {
            let mut starter_row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(item_gap));
            for (id, label, action) in [
                ("thread-starter-files", "Browse Files", "files"),
                ("thread-starter-terminal", "Open Terminal", "terminal"),
                ("thread-starter-diff", "Review Diff", "diff"),
                ("thread-starter-ide", "Switch to IDE", "ide"),
            ] {
                starter_row = starter_row.child(
                    div()
                        .id(id)
                        .px(px(row_px))
                        .py(px(row_py))
                        .rounded(px(chip_r))
                        .bg(rgba8(chrome.bg_elevated))
                        .border_1()
                        .border_color(rgba8(border))
                        .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                        .text_xs()
                        .text_color(rgba8(chrome.fg_secondary))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_starter_chip_action(action);
                            cx.notify();
                        }))
                        .child(label),
                );
            }
            el.child(starter_row)
        })
        .when(!kiosk && view.oc.active_session_id.is_some(), |el| {
            let mut bar = div()
                .id("thread-oc-session-bar")
                .debug_selector(|| "thread-oc-session-bar".to_owned())
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(item_gap))
                .px(px(pad))
                .py_1()
                .rounded(px(card_r))
                .bg(rgba8(chrome.bg_recessed))
                .border_1()
                .border_color(rgba8(border))
                .child(
                    div()
                        .id("thread-oc-mode")
                        .debug_selector(|| "thread-oc-mode".to_owned())
                        .px_2()
                        .py_0p5()
                        .rounded(px(chip_r))
                        .bg(rgba8(chrome.bg_selection))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba8(chrome.accent_primary))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.oc_cycle_agent_mode();
                            cx.notify();
                        }))
                        .child(view.oc.agent_mode.clone()),
                );
            for (id, label, action_idx) in [
                ("thread-oc-compact", "Compact", 0u8),
                ("thread-oc-fork", "Fork", 1u8),
                ("thread-oc-undo", "Undo", 2u8),
                ("thread-oc-redo", "Redo", 3u8),
                ("thread-oc-archive", "Archive", 4u8),
                ("thread-oc-interrupt", "Stop", 5u8),
            ] {
                bar = bar.child(
                    div()
                        .id(id)
                        .debug_selector(move || id.to_owned())
                        .px_2()
                        .py_0p5()
                        .rounded(px(chip_r))
                        .bg(rgba8(chrome.bg_elevated))
                        .border_1()
                        .border_color(rgba8(border))
                        .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                        .text_xs()
                        .text_color(rgba8(chrome.fg_secondary))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            match action_idx {
                                0 => this.oc_compact(),
                                1 => this.oc_fork_session(),
                                2 => this.oc_revert(srx_proto::RevertPhaseDto::Undo),
                                3 => this.oc_revert(srx_proto::RevertPhaseDto::Redo),
                                4 => this.oc_archive_session(),
                                _ => this.oc_interrupt(),
                            }
                            cx.notify();
                        }))
                        .child(label),
                );
            }
            el.child(bar)
        })
        .when_some(view.oc.btw_answer.clone(), |el, answer| {
            el.child(
                div()
                    .id("thread-btw-banner")
                    .debug_selector(|| "thread-btw-banner".to_owned())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px(px(pad))
                    .py_1()
                    .rounded(px(card_r))
                    .bg(rgba8(chrome.bg_elevated))
                    .border_1()
                    .border_color(rgba8(border))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgba8(chrome.accent_primary))
                                    .child("[btw]"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgba8(chrome.fg_secondary))
                                    .child(answer),
                            ),
                    )
                    .child(
                        div()
                            .id("thread-btw-dismiss")
                            .debug_selector(|| "thread-btw-dismiss".to_owned())
                            .flex_shrink_0()
                            .px_2()
                            .py_0p5()
                            .rounded(px(chip_r))
                            .text_xs()
                            .text_color(rgba8(chrome.fg_muted))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.oc.btw_answer = None;
                                cx.notify();
                            }))
                            .child("Dismiss"),
                    ),
            )
        })
        .when(!kiosk && (view.has_active_chat_turn() || view.chat_turn.last_error.is_some()), |el| {
            let blocks =
                crate::daemon_chat::parse_chat_markdown_blocks(&view.chat_turn.assistant_text);
            let tool_calls = view.chat_turn.tool_calls.clone();
            let pending_approval = view.chat_turn.pending_approval.clone();
            let error_banner = view
                .chat_turn
                .last_error
                .as_ref()
                .map(|(code, detail)| crate::daemon_chat::desktop_error_banner(*code, detail));
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p(px(pad))
                    .rounded(px(card_r))
                    .bg(rgba8(chrome.bg_elevated))
                    .border_1()
                    .border_color(rgba8(border))
                    .when(view.has_active_chat_turn(), |c| {
                        c.child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgba8(chrome.accent_primary))
                                .child(format!("Streaming ({:?})", view.chat_turn.phase)),
                        )
                    })
                    .children(blocks.into_iter().map(|blk| match blk {
                        crate::daemon_chat::ChatMarkdownBlock::Heading { text, .. } => div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba8(chrome.fg_primary))
                            .child(text),
                        crate::daemon_chat::ChatMarkdownBlock::CodeBlock { code, .. } => div()
                            .p_2()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_canvas))
                            .text_xs()
                            .text_color(rgba8(chrome.fg_primary))
                            .child(code),
                        crate::daemon_chat::ChatMarkdownBlock::BulletList(items) => div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(items.into_iter().map(|it| {
                                div()
                                    .text_xs()
                                    .text_color(rgba8(chrome.fg_primary))
                                    .child(format!("• {it}"))
                            })),
                        crate::daemon_chat::ChatMarkdownBlock::Paragraph(text) => div()
                            .text_xs()
                            .text_color(rgba8(chrome.fg_primary))
                            .child(text),
                    }))
                    .children(tool_calls.into_iter().map(|tc| {
                        let st = if !tc.done {
                            "running"
                        } else if tc.ok == Some(true) {
                            "ok"
                        } else {
                            "err"
                        };
                        div()
                            .text_xs()
                            .text_color(rgba8(chrome.fg_secondary))
                            .child(format!("[tool:{}] {st} {}", tc.tool_name, tc.args_summary))
                    }))
                    .when_some(error_banner, |c, banner| {
                        c.child(
                            div()
                                .p_2()
                                .rounded(px(chip_r))
                                .bg(rgba8(chrome.bg_recessed))
                                .text_xs()
                                .text_color(rgba8(spec.chrome().status_fail))
                                .child(banner),
                        )
                    })
                    .when_some(pending_approval, |c, appr| {
                        let aid_allow = appr.approval_id.clone();
                        let dig_allow = appr.payload_blake3.clone();
                        let aid_sess = appr.approval_id.clone();
                        let dig_sess = appr.payload_blake3.clone();
                        let aid_deny = appr.approval_id.clone();
                        let dig_deny = appr.payload_blake3.clone();
                        c.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_2()
                                .rounded(px(chip_r))
                                .bg(rgba8(chrome.bg_recessed))
                                .border_1()
                                .border_color(rgba8(zone1_accent_border_ref(
                                    theme_id, chrome, intent,
                                )))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgba8(chrome.fg_primary))
                                        .child(format!("Approval required: {}", appr.summary)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap_2()
                                        .child(
                                            div()
                                                .id("thread-appr-allow")
                                                .px_2()
                                                .py_1()
                                                .rounded(px(chip_r))
                                                .bg(rgba8(chrome.accent_primary))
                                                .text_xs()
                                                .text_color(rgba8(chrome.accent_on_primary))
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let dwelled = this
                                                        .approval_dwell_started_at
                                                        .is_some_and(|t| {
                                                            t.elapsed().as_millis() >= 500
                                                        });
                                                    if !dwelled {
                                                        this.status_message =
                                                            "Hold 500 ms before confirming approval."
                                                                .to_owned();
                                                        cx.notify();
                                                        return;
                                                    }
                                                    this.ensure_chat_stream_worker();
                                                    if let Some(w) = this.chat_stream_worker.as_ref()
                                                    {
                                                        let _ = w.send(
                                                            crate::daemon_chat::DesktopChatCommand::Approve {
                                                                approval_id: aid_allow.clone(),
                                                                allow: true,
                                                                allow_session: false,
                                                                payload_blake3: Some(dig_allow.clone()),
                                                            },
                                                        );
                                                    }
                                                    cx.notify();
                                                }))
                                                .child("Allow once"),
                                        )
                                        .child(
                                            div()
                                                .id("thread-appr-session")
                                                .px_2()
                                                .py_1()
                                                .rounded(px(chip_r))
                                                .bg(rgba8(chrome.bg_selection))
                                                .text_xs()
                                                .text_color(rgba8(chrome.fg_primary))
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let dwelled = this
                                                        .approval_dwell_started_at
                                                        .is_some_and(|t| {
                                                            t.elapsed().as_millis() >= 500
                                                        });
                                                    if !dwelled {
                                                        this.status_message =
                                                            "Hold 500 ms before confirming approval."
                                                                .to_owned();
                                                        cx.notify();
                                                        return;
                                                    }
                                                    this.ensure_chat_stream_worker();
                                                    if let Some(w) = this.chat_stream_worker.as_ref()
                                                    {
                                                        let _ = w.send(
                                                            crate::daemon_chat::DesktopChatCommand::Approve {
                                                                approval_id: aid_sess.clone(),
                                                                allow: true,
                                                                allow_session: true,
                                                                payload_blake3: Some(dig_sess.clone()),
                                                            },
                                                        );
                                                    }
                                                    cx.notify();
                                                }))
                                                .child("Allow session"),
                                        )
                                        .child(
                                            div()
                                                .id("thread-appr-deny")
                                                .px_2()
                                                .py_1()
                                                .rounded(px(chip_r))
                                                .bg(rgba8(chrome.bg_elevated))
                                                .text_xs()
                                                .text_color(rgba8(chrome.fg_secondary))
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.ensure_chat_stream_worker();
                                                    if let Some(w) = this.chat_stream_worker.as_ref()
                                                    {
                                                        let _ = w.send(
                                                            crate::daemon_chat::DesktopChatCommand::Approve {
                                                                approval_id: aid_deny.clone(),
                                                                allow: false,
                                                                allow_session: false,
                                                                payload_blake3: Some(dig_deny.clone()),
                                                            },
                                                        );
                                                    }
                                                    cx.notify();
                                                }))
                                                .child("Deny"),
                                        ),
                                ),
                        )
                    }),
            )
        })
        .when(!kiosk, |el| {
            el.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .p(px(pad))
                    .rounded(px(card_r))
                    .bg(rgba8(chrome.bg_elevated))
                    .border_1()
                    .border_color(rgba8(pane_border_ref(composer_focused, theme_id, chrome)))
                    .child(
                        div()
                            .id("thread-composer-mode")
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_selection))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba8(chrome.accent_primary))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.oc.cycle_chat_mode();
                                cx.notify();
                            }))
                            .child(mode_label),
                    )
                    .child(
                        div()
                            .id("thread-composer-input")
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_canvas))
                            .text_xs()
                            .text_color(rgba8(if view.oc.chat_composer.input.is_empty() {
                                chrome.fg_muted
                            } else {
                                chrome.fg_primary
                            }))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.focus_input(InputTarget::ChatComposer);
                                cx.notify();
                            }))
                            .child(composer_text),
                    )
                    .when(view.has_active_chat_turn(), |row| {
                        row.child(
                            div()
                                .id("thread-composer-stop")
                                .px_3()
                                .py_1()
                                .rounded(px(chip_r))
                                .bg(rgba8(chrome.bg_recessed))
                                .border_1()
                                .border_color(rgba8(border))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgba8(spec.chrome().status_fail))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.oc_interrupt();
                                    cx.notify();
                                }))
                                .child("Stop"),
                        )
                    })
                    .child(
                        div()
                            .id("thread-composer-send")
                            .debug_selector(|| "thread-composer-send".to_owned())
                            .px_3()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.accent_primary))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba8(chrome.accent_on_primary))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.submit_chat_composer_live();
                                cx.notify();
                            }))
                            .child("Send"),
                    ),
            )
        })
}

fn render_thread_card(
    view: &SharbhDesktopView,
    card: &ThreadCard,
    pad: f32,
    cx: &mut Context<'_, SharbhDesktopView>,
) -> impl IntoElement {
    let theme_id = view.shell.theme_ref();
    let chrome = view.shell.active_palette();
    let chrome = chrome.chrome();
    let border = chrome_border_ref(theme_id, chrome);
    let intent = view.shell.active_effect_intent();
    let card_r = morph_card_radius_px(intent);
    let chip_r = morph_chip_radius_px(intent);
    let selected = view.oc.selected_turn_id == Some(card.turn_id);
    let (kind_label, kind_glyph) = card_kind_meta(card.kind);
    let kiosk = view.shell.is_kiosk_tv();
    let turn_id = card.turn_id;

    let mut chips = div().flex().flex_row().flex_wrap().gap_1();
    for cid in &card.change_ids {
        let short = format_short_change_id(cid);
        chips = chips.child(
            div()
                .id(SharedString::from(format!("card-{turn_id}-cid-{short}")))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(px(chip_r))
                .bg(rgba8(chrome.bg_recessed))
                .border_1()
                .border_color(rgba8(border))
                .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                .text_xs()
                .text_color(rgba8(chrome.accent_primary))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_inspector(Some(srx_kit::ToolId::Review));
                    cx.notify();
                }))
                .child(icon("sharbh-change-id", 11.0, chrome.accent_primary))
                .child(short),
        );
    }

    div()
        .id(SharedString::from(format!("thread-card-{turn_id}")))
        .flex()
        .flex_col()
        .gap_2()
        .p(px(pad))
        .rounded(px(card_r))
        .bg(rgba8(if selected {
            chrome.bg_selection
        } else {
            chrome.bg_elevated
        }))
        .border_1()
        .border_color(rgba8(pane_border_ref(selected, theme_id, chrome)))
        .hover(|s| s.bg(rgba8(chrome.bg_hover)))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(icon(kind_glyph, 12.0, chrome.accent_primary))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgba8(chrome.fg_muted))
                                .child(format!("{kind_label} · Turn {turn_id}")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgba8(chrome.fg_primary))
                                .child(card.title.clone()),
                        ),
                )
                .when(!kiosk, |el| {
                    el.child(
                        div()
                            .id(SharedString::from(format!("thread-fork-{turn_id}")))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .rounded(px(chip_r))
                            .bg(rgba8(chrome.bg_recessed))
                            .border_1()
                            .border_color(rgba8(border))
                            .hover(|s| s.bg(rgba8(chrome.bg_hover)))
                            .text_xs()
                            .text_color(rgba8(chrome.fg_secondary))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let res = this.fork_thread_at_card(turn_id, true).map(|_| ());
                                this.apply_action_status(res);
                                cx.notify();
                            }))
                            .child(icon("fork", 11.0, chrome.fg_muted))
                            .child("Fork"),
                    )
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgba8(chrome.fg_secondary))
                .child(card.body.clone()),
        )
        .when(!card.change_ids.is_empty(), |el| el.child(chips))
}

/// Formats the thread header label, promoting to `Multiplayer Thread` when joined or peered.
pub(crate) fn thread_header_badge(
    peer_count: usize,
    in_call: bool,
    active_room_id: Option<&str>,
    active_worktree_id: &str,
    op_count: usize,
    open_comment_count: usize,
) -> String {
    let multiplayer = in_call || peer_count > 0;
    let thread_kind = if multiplayer {
        "Multiplayer Thread"
    } else {
        "Thread"
    };
    let scope_id = if multiplayer {
        active_room_id.unwrap_or(active_worktree_id)
    } else {
        active_worktree_id
    };
    format!("{thread_kind} · {scope_id} · {op_count} ops · {open_comment_count} open comments")
}

#[cfg(test)]
mod thread_header_tests {
    use super::thread_header_badge;

    #[test]
    fn thread_header_promotes_to_multiplayer_and_shows_active_room_id() {
        assert_eq!(
            thread_header_badge(0, false, None, "vwt-main", 2, 1),
            "Thread · vwt-main · 2 ops · 1 open comments"
        );
        assert_eq!(
            thread_header_badge(0, true, Some("room-7"), "vwt-main", 2, 1),
            "Multiplayer Thread · room-7 · 2 ops · 1 open comments"
        );
        assert_eq!(
            thread_header_badge(2, true, Some("room-7"), "vwt-main", 2, 1),
            "Multiplayer Thread · room-7 · 2 ops · 1 open comments"
        );
    }
}
