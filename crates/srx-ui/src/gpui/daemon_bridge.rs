//! Bounded async background IPC dispatcher, wakeup flag, and MCP DTO scrubbing
//! (`design/reliability.md` Phase 3).

use crate::daemon::{
    DesktopDaemonClient, DesktopLiveAction, DesktopLiveResult, DesktopLiveState, WorkerRequestMeta,
};
use crate::gpui_app::SharbhDesktopView;
use crate::terminal::{DEFAULT_TERM_COLS, DEFAULT_TERM_ROWS, TerminalScreen};
use gpui::{AsyncApp, Context, WeakEntity};
use srx_kit::{PacingTier, PartRegion, SurfaceError};
use srx_proto::{McpCallResp, McpGrantDto, SessionReadReq, SwarmEventSubscribeRequest};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

/// Zero-dependency async wakeup flag signaled by [`crate::daemon::DaemonWorker`].
#[derive(Default)]
pub(crate) struct WakeupFlag {
    state: std::sync::Mutex<(bool, Option<std::task::Waker>)>,
}

impl WakeupFlag {
    pub(crate) fn notify(&self) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.0 = true;
            guard.1.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    pub(crate) fn wait(&self) -> WakeupFuture<'_> {
        WakeupFuture { flag: self }
    }
}

pub(crate) struct WakeupFuture<'a> {
    flag: &'a WakeupFlag,
}

impl std::future::Future for WakeupFuture<'_> {
    type Output = ();

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let mut guard = self.flag.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.0 {
            guard.0 = false;
            guard.1 = None;
            std::task::Poll::Ready(())
        } else {
            guard.1 = Some(cx.waker().clone());
            std::task::Poll::Pending
        }
    }
}

pub(crate) type BgIpcApplyFn = Box<dyn FnOnce(&mut SharbhDesktopView) + Send + 'static>;
pub(crate) type BgIpcTask = Box<dyn FnOnce() -> BgIpcApplyFn + Send + 'static>;

pub(crate) const BG_IPC_QUEUE_CAP: usize = 64;

/// Bounded, lazily spawned background IPC dispatcher that runs blocking daemon RPCs
/// off the GPUI UI thread and marshals view mutations back via [`WakeupFlag`].
pub(crate) struct BgIpcDispatcher {
    tx: std::sync::Mutex<Option<std::sync::mpsc::SyncSender<BgIpcTask>>>,
    apply_tx: std::sync::mpsc::Sender<BgIpcApplyFn>,
    apply_rx: std::sync::Mutex<std::sync::mpsc::Receiver<BgIpcApplyFn>>,
    wakeup: std::sync::Arc<WakeupFlag>,
}

impl BgIpcDispatcher {
    pub(crate) fn new(wakeup: std::sync::Arc<WakeupFlag>) -> Self {
        let (apply_tx, apply_rx) = std::sync::mpsc::channel();
        Self {
            tx: std::sync::Mutex::new(None),
            apply_tx,
            apply_rx: std::sync::Mutex::new(apply_rx),
            wakeup,
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.tx.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    pub(crate) fn submit(&self, task: BgIpcTask) -> bool {
        let mut guard = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let (tx, rx) = std::sync::mpsc::sync_channel::<BgIpcTask>(BG_IPC_QUEUE_CAP);
            let apply_tx = self.apply_tx.clone();
            let wakeup = std::sync::Arc::clone(&self.wakeup);
            let spawned = std::thread::Builder::new()
                .name("srx-ui-bg-ipc".to_owned())
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        let apply = job();
                        if apply_tx.send(apply).is_err() {
                            break;
                        }
                        wakeup.notify();
                    }
                });
            if spawned.is_err() {
                return false;
            }
            *guard = Some(tx);
        }
        match guard.as_ref() {
            Some(tx) => tx.try_send(task).is_ok(),
            None => false,
        }
    }

    pub(crate) fn take_pending(&self) -> Vec<BgIpcApplyFn> {
        let mut out = Vec::new();
        let guard = self.apply_rx.lock().unwrap_or_else(|e| e.into_inner());
        while let Ok(apply) = guard.try_recv() {
            out.push(apply);
        }
        out
    }
}

impl Drop for BgIpcDispatcher {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tx.lock() {
            let _ = guard.take();
        }
    }
}

impl SharbhDesktopView {
    /// Dispatches a blocking daemon RPC onto the bounded background IPC worker thread.
    pub(crate) fn dispatch_bg_ipc<F>(&self, work: F) -> bool
    where
        F: FnOnce() -> BgIpcApplyFn + Send + 'static,
    {
        self.bg_ipc.submit(Box::new(work))
    }

    /// Drains completed background IPC apply callbacks without blocking.
    pub(crate) fn drain_bg_ipc_callbacks(&mut self) -> usize {
        let pending = self.bg_ipc.take_pending();
        let count = pending.len();
        for apply in pending {
            apply(self);
        }
        count
    }
}

pub(crate) fn scrub_mcp_text_bounded(text: &str, max_bytes: usize) -> String {
    use srx_policy::{LinearSecretMatcher, SecretMatcher};
    let (clean, _) = LinearSecretMatcher::new().redact(text);
    let stripped: String = clean
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if stripped.len() <= max_bytes {
        return stripped;
    }
    let mut end = max_bytes;
    while end > 0 && !stripped.is_char_boundary(end) {
        end -= 1;
    }
    stripped[..end].to_owned()
}

pub(crate) fn scrub_mcp_grant_dto(mut grant: McpGrantDto) -> McpGrantDto {
    grant.session_id = scrub_mcp_text_bounded(&grant.session_id, 96);
    grant.server_id = scrub_mcp_text_bounded(&grant.server_id, 96);
    grant.tool_name = scrub_mcp_text_bounded(&grant.tool_name, 96);
    grant.schema_digest_hex = scrub_mcp_text_bounded(&grant.schema_digest_hex, 64);
    grant.tool_fingerprint_hex = scrub_mcp_text_bounded(&grant.tool_fingerprint_hex, 64);
    grant
}

pub(crate) fn scrub_mcp_call_resp(mut resp: McpCallResp) -> McpCallResp {
    resp.session_id = scrub_mcp_text_bounded(&resp.session_id, 96);
    resp.server_id = scrub_mcp_text_bounded(&resp.server_id, 96);
    resp.tool_name = scrub_mcp_text_bounded(&resp.tool_name, 96);
    resp.policy_verdict = scrub_mcp_text_bounded(&resp.policy_verdict, 64);
    resp.result_json = scrub_mcp_text_bounded(&resp.result_json, 4_096);
    resp.error = resp.error.take().map(|e| scrub_mcp_text_bounded(&e, 240));
    resp.stderr_tail = resp
        .stderr_tail
        .take()
        .map(|s| scrub_mcp_text_bounded(&s, 512));
    resp
}

impl SharbhDesktopView {
    /// Applies a [`DesktopLiveState`] snapshot to selections, emulators, and thread lists.
    pub fn apply_daemon_snapshot(&mut self, state: DesktopLiveState) {
        let is_kiosk = self.shell.is_kiosk_tv();
        let connected = state.connected;
        let wt_count = state.worktrees.len();
        let th_count = state.threads.len();
        let sess_count = state.sessions.len();
        let approval_count = state.pending_approval_count;
        let gate_count = state.open_gate_count;

        let live_worktrees: BTreeSet<String> =
            state.worktrees.iter().map(|w| w.id.clone()).collect();
        let live_runs: BTreeSet<String> = state.runs.iter().map(|r| r.id.clone()).collect();
        let live_sessions: BTreeSet<String> = state
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect();
        let first_wt = state.worktrees.first().map(|w| w.id.clone());
        let first_run = state.runs.first().map(|r| r.id.clone());
        let first_sess = state.sessions.first().map(|s| s.session_id.clone());

        self.oc.threads = state.threads.clone();
        self.oc.thread_checkpoints = state.thread_checkpoints.clone();
        self.oc.thread_queue = state.thread_queue.clone();
        if let Some(id) = &self.oc.active_thread_id
            && !self.oc.threads.iter().any(|t| &t.id == id)
        {
            self.oc.active_thread_id = None;
        }
        if self.oc.active_thread_id.is_none() {
            self.oc.active_thread_id = self.oc.threads.first().map(|t| t.id.clone());
        }

        let _ = self.shell.apply_live_state_snapshot(state);
        self.observe_quota_rotation();
        if is_kiosk {
            self.tv_disconnected_secs = 0;
        }
        if let Some(id) = &self.selected_worktree
            && !live_worktrees.contains(id)
        {
            self.selected_worktree = None;
        }
        if self.selected_worktree.is_none() {
            self.selected_worktree = first_wt;
        }
        if let Some(id) = &self.selected_run
            && !live_runs.contains(id)
        {
            self.selected_run = None;
        }
        if self.selected_run.is_none() {
            self.selected_run = first_run;
        }
        if connected {
            self.evict_removed_sessions(&live_sessions);
        }
        if self.selected_session.is_none() {
            self.selected_session = first_sess;
        }
        self.status_message = format!(
            "Synced: {wt_count} worktrees, {th_count} threads, {sess_count} sessions, {approval_count} approvals, {gate_count} open gates."
        );
        self.mark_region_dirty(PartRegion::TopBar);
        self.mark_region_dirty(PartRegion::MainStage);
        self.mark_region_dirty(PartRegion::StatusBar);
    }

    /// Decodes a local PNG/JPEG/WebP raster off the UI thread into the shared `<= 32 MiB` LRU cache.
    pub fn decode_preview_raster_async(
        &mut self,
        cache_key: String,
        raw_bytes: Vec<u8>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.raster_cache.get(&cache_key).is_some() {
            return;
        }
        self.raster_decode_task = Some(cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let decoded = cx
                    .background_executor()
                    .spawn(async move { crate::media::decode_local_raster_bounded(&raw_bytes) })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    match decoded {
                        Ok(img) => {
                            let _ = view.raster_cache.insert(cache_key, img);
                            view.mark_region_dirty(PartRegion::MainStage);
                        }
                        Err(err) => {
                            view.status_message = format!("Raster decode blocked: {err}");
                        }
                    }
                    cx.notify();
                });
            },
        ));
    }

    /// Evicts a single decoded local raster preview on close.
    pub fn evict_preview_raster(&mut self, cache_key: &str) -> bool {
        self.raster_cache.evict(cache_key)
    }

    /// Drops all cached decoded local rasters.
    pub fn clear_preview_rasters(&mut self) {
        self.raster_cache.clear();
    }

    /// Starts the persistent 3-lane [`crate::daemon::DaemonWorker`] and async wakeup drain task.
    pub fn start_daemon_worker(&mut self, cx: &mut Context<'_, Self>) {
        if self.daemon_worker.is_some() {
            return;
        }
        let Some(dir) = self.shell.daemon_state_dir() else {
            return;
        };
        let wakeup = std::sync::Arc::clone(&self.daemon_wakeup);
        let notify_cb: crate::daemon::WorkerWakeupFn = std::sync::Arc::new(move || {
            wakeup.notify();
        });
        let worker = DesktopDaemonClient::new(dir).spawn_worker_with_wakeup(Some(notify_cb));
        self.daemon_worker = Some(worker);
        let drain_wakeup = std::sync::Arc::clone(&self.daemon_wakeup);
        self.daemon_worker_drain_task = Some(cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                loop {
                    drain_wakeup.wait().await;
                    let Ok(keep_going) = this.update(cx, |view, cx| {
                        if view.daemon_worker.is_none() && !view.bg_ipc.is_running() {
                            return false;
                        }
                        if view.drain_daemon_worker_responses() > 0 {
                            cx.notify();
                        }
                        true
                    }) else {
                        break;
                    };
                    if !keep_going {
                        break;
                    }
                }
            },
        ));
    }

    /// Queues one action onto the persistent 3-lane [`crate::daemon::DaemonWorker`].
    pub fn submit_daemon_action(
        &mut self,
        action: DesktopLiveAction,
        session_id: Option<String>,
        is_global_control: bool,
    ) -> Result<u64, SurfaceError> {
        let Some(worker) = self.daemon_worker.as_ref() else {
            return Err(SurfaceError::Platform(
                "daemon worker not running".to_owned(),
            ));
        };
        self.daemon_req_seq = self.daemon_req_seq.wrapping_add(1);
        let req_id = self.daemon_req_seq;
        let meta = WorkerRequestMeta {
            req_id,
            worktree_id: self.selected_worktree.clone(),
            session_id,
            view_epoch: None,
            stream_seq: 0,
            is_global_control,
        };
        worker.submit_with_meta(meta, action)?;
        Ok(req_id)
    }

    /// Drains completed envelopes from [`crate::daemon::DaemonWorker`] and background IPC callbacks without blocking.
    pub fn drain_daemon_worker_responses(&mut self) -> usize {
        let mut count = self.drain_bg_ipc_callbacks();
        count += self.drain_chat_stream_updates();
        let Some(worker) = self.daemon_worker.as_ref() else {
            return count;
        };
        let mut drained = Vec::new();
        while let Some(env) = worker.try_recv_envelope() {
            drained.push(env);
        }
        let metrics = worker.metrics();
        self.shell.record_ipc_metrics(&metrics);
        count += drained.len();
        for env in drained {
            match env.result {
                Ok(DesktopLiveResult::Snapshot(snapshot)) => {
                    self.apply_daemon_snapshot(*snapshot);
                }
                Ok(DesktopLiveResult::SessionOutput(resp)) => {
                    if let Some(sid) = env.meta.session_id {
                        let after_seq = *self.session_cursors.get(&sid).unwrap_or(&0);
                        self.session_cursors.insert(sid.clone(), resp.next_seq);
                        if !resp.data_utf8.is_empty() {
                            self.terminal_emulators
                                .entry(sid)
                                .or_insert_with(|| {
                                    TerminalScreen::new(DEFAULT_TERM_COLS, DEFAULT_TERM_ROWS)
                                })
                                .feed(&resp.data_utf8);
                            self.stream_poll_count = self.stream_poll_count.saturating_add(1);
                            self.mark_region_dirty(PartRegion::TerminalDock);
                        } else if resp.next_seq != after_seq || !resp.alive {
                            self.mark_region_dirty(PartRegion::TerminalDock);
                        }
                    }
                }
                Ok(DesktopLiveResult::SwarmEvents(events)) => {
                    if !events.is_empty() && self.apply_polled_swarm_events(events) > 0 {
                        self.mark_region_dirty(PartRegion::StatusBar);
                    }
                }
                Err(_) if self.shell.is_kiosk_tv() => {
                    self.tv_disconnected_secs = self.tv_disconnected_secs.saturating_add(1);
                    self.mark_region_dirty(PartRegion::StatusBar);
                }
                Ok(res) => {
                    if self.apply_outliner_live_result(res) {
                        self.mark_region_dirty(PartRegion::MainStage);
                    }
                }
                Err(err) => {
                    self.status_message = format!("Daemon error: {err}");
                    if self.outliner.active {
                        self.outliner.last_error = Some(err.to_string());
                        self.outliner.save_in_flight = false;
                        self.mark_region_dirty(PartRegion::MainStage);
                    }
                    self.mark_region_dirty(PartRegion::StatusBar);
                }
            }
        }
        count
    }

    /// Restarts the background stream loop if it halted under `Dormant0Hz` and is now active.
    pub fn wake_live_stream_loop(&mut self, cx: &mut Context<'_, Self>) {
        if !self.live_stream_loop_running && self.stream_interval_ms().is_some() {
            self.start_live_stream_loop(cx);
        }
    }

    /// Spawns a paced background loop that halts completely under `Dormant0Hz`.
    pub fn start_live_stream_loop(&mut self, cx: &mut Context<'_, Self>) {
        if self.live_stream_loop_running || self.stream_interval_ms().is_none() {
            return;
        }
        self.start_daemon_worker(cx);
        self.live_stream_loop_running = true;
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let started = std::time::Instant::now();
            let mut swarm_elapsed_ms: u64 = 0;
            let mut pressure_elapsed_ms: u64 = 0;
            let mut cached_client: Option<(PathBuf, std::sync::Arc<DesktopDaemonClient>)> = None;
            loop {
                let Ok((interval, tier, kiosk_tv, state_dir_opt, has_worker, targets)) = this
                    .read_with(cx, |view, _| {
                        let mut reqs = Vec::new();
                        for sess in view.shell.live_state().sessions.iter().take(4) {
                            let cursor = *view.session_cursors.get(&sess.session_id).unwrap_or(&0);
                            reqs.push((sess.session_id.clone(), cursor));
                        }
                        (
                            view.stream_interval_ms(),
                            view.active_pacing_tier(),
                            view.shell.is_kiosk_tv(),
                            view.shell.daemon_state_dir(),
                            view.daemon_worker.is_some(),
                            reqs,
                        )
                    })
                else {
                    break;
                };
                let Some(wait_ms) = interval else {
                    let _ = this.update(cx, |view, _| {
                        view.live_stream_loop_running = false;
                    });
                    break;
                };
                if tier == PacingTier::Dormant0Hz {
                    let _ = this.update(cx, |view, _| {
                        view.live_stream_loop_running = false;
                    });
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(wait_ms))
                    .await;
                let elapsed_us = started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                let Ok(should_wake) =
                    this.update(cx, |view, _| view.shell.pacer.should_wake(elapsed_us, tier))
                else {
                    break;
                };
                if !should_wake {
                    continue;
                }
                swarm_elapsed_ms = swarm_elapsed_ms.saturating_add(wait_ms);
                pressure_elapsed_ms = pressure_elapsed_ms.saturating_add(wait_ms);

                if kiosk_tv {
                    if has_worker {
                        let updated = this.update(cx, |view, _| {
                            view.tv_minute_tick = started.elapsed().as_secs() / 60;
                            let _ =
                                view.submit_daemon_action(DesktopLiveAction::Refresh, None, true);
                        });
                        if updated.is_err() {
                            break;
                        }
                    } else if let Some(state_dir) = state_dir_opt {
                        let client = match &cached_client {
                            Some((dir, c)) if *dir == state_dir => std::sync::Arc::clone(c),
                            _ => {
                                let c = std::sync::Arc::new(DesktopDaemonClient::new(
                                    state_dir.clone(),
                                ));
                                cached_client = Some((state_dir, std::sync::Arc::clone(&c)));
                                c
                            }
                        };
                        let refresh_res = cx
                            .background_executor()
                            .spawn(async move { client.execute(DesktopLiveAction::Refresh) })
                            .await;
                        let updated = this.update(cx, |view, cx| {
                            view.tv_minute_tick = started.elapsed().as_secs() / 60;
                            match refresh_res {
                                Ok(DesktopLiveResult::Snapshot(snapshot)) => {
                                    view.tv_disconnected_secs = 0;
                                    view.shell.daemon_snapshot = snapshot.to_snapshot();
                                    view.mark_region_dirty(PartRegion::StatusBar);
                                }
                                _ => {
                                    view.tv_disconnected_secs =
                                        view.tv_disconnected_secs.saturating_add(1);
                                    view.mark_region_dirty(PartRegion::StatusBar);
                                }
                            }
                            cx.notify();
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                    continue;
                }

                if !targets.is_empty() && has_worker {
                    let queued = this.update(cx, |view, _| {
                        view.maybe_flush_outliner_autosave();
                        for (sid, after_seq) in targets {
                            let _ = view.submit_daemon_action(
                                DesktopLiveAction::ReadSession(SessionReadReq {
                                    session_id: sid.clone(),
                                    after_seq,
                                    max_bytes: Some(16_384),
                                }),
                                Some(sid),
                                false,
                            );
                        }
                    });
                    if queued.is_err() {
                        break;
                    }
                } else if has_worker {
                    let queued = this.update(cx, |view, _| {
                        view.maybe_flush_outliner_autosave();
                    });
                    if queued.is_err() {
                        break;
                    }
                }
                if swarm_elapsed_ms >= 1000 && has_worker {
                    swarm_elapsed_ms = 0;
                    let queued = this.update(cx, |view, _| {
                        let _ = view.submit_daemon_action(
                            DesktopLiveAction::SubscribeSwarmEvents(SwarmEventSubscribeRequest {
                                run_id: None,
                                max_events: 16,
                            }),
                            None,
                            true,
                        );
                    });
                    if queued.is_err() {
                        break;
                    }
                }
                if pressure_elapsed_ms >= 2_000
                    && let Some(state_dir) = state_dir_opt
                {
                    pressure_elapsed_ms = 0;
                    let ack_state_dir = state_dir.clone();
                    let fetched = cx
                        .background_executor()
                        .spawn(async move {
                            DesktopDaemonClient::new(state_dir)
                                .subscribe_ui_pressure(Duration::from_millis(25))
                        })
                        .await;
                    if let Ok(events) = fetched
                        && !events.is_empty()
                    {
                        let push_res = this.update(cx, |view, cx| {
                            let (applied, yield_ack) = view.apply_live_pressure_events(&events);
                            if applied > 0 {
                                cx.notify();
                            }
                            yield_ack
                        });
                        match push_res {
                            Ok(Some(ack)) => {
                                cx.background_executor()
                                    .spawn(async move {
                                        let _ = DesktopDaemonClient::new(ack_state_dir)
                                            .report_ui_effects_yield_ack(&ack);
                                    })
                                    .detach();
                            }
                            Ok(None) => {}
                            Err(_) => break,
                        }
                    }
                }
            }
        })
        .detach();
    }
}
