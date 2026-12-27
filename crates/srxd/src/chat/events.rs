//! Lossless control + coalesced delta event bus for `CMD_EVENTS_SUBSCRIBE` (`0x00CE`).

use srx_proto::{ChatStreamEventKind, DaemonEventFrame};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc};

/// Maximum buffered historical daemon events kept for replay.
pub const MAX_RECENT_CHAT_EVENTS: usize = 256;
/// Capacity of the lossy delta broadcast channel.
pub const DELTA_BROADCAST_CAPACITY: usize = 256;
/// Capacity of each subscriber's lossless control channel.
pub const CONTROL_CHANNEL_CAPACITY: usize = 64;

/// Returns `true` for lifecycle/approval events that must never be silently dropped.
pub fn is_control_event_kind(ev: &ChatStreamEventKind) -> bool {
    !matches!(
        ev,
        ChatStreamEventKind::TextDelta { .. }
            | ChatStreamEventKind::ReasoningDelta { .. }
            | ChatStreamEventKind::ToolCallOutput { .. }
    )
}

/// Inspects a serialized `chat.stream` JSON payload to classify control vs delta events.
pub fn is_control_event_payload(topic: &str, payload_json: &str) -> bool {
    if topic != "chat.stream" {
        return true;
    }
    serde_json::from_str::<ChatStreamEventKind>(payload_json)
        .map(|ev| is_control_event_kind(&ev))
        .unwrap_or(true)
}

fn matches_filter(frame: &DaemonEventFrame, topics: &[String], session_id: Option<&str>) -> bool {
    if !topics.is_empty() && !topics.iter().any(|t| t == &frame.topic) {
        return false;
    }
    if let Some(target_sid) = session_id
        && frame.topic == "chat.stream"
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&frame.payload_json)
        && let Some(ev_sid) = val.get("session_id").and_then(|v| v.as_str())
        && ev_sid != target_sid
    {
        return false;
    }
    true
}

struct ControlSubscriber {
    tx: mpsc::Sender<DaemonEventFrame>,
    topics: Vec<String>,
    session_id: Option<String>,
    pending_snapshot_reset: Arc<AtomicBool>,
}

/// Subscription handle returned by [`ChatEventBus::subscribe`].
pub struct ChatEventSubscription {
    pub backlog: Vec<DaemonEventFrame>,
    pub resync_required: bool,
    pub control_rx: mpsc::Receiver<DaemonEventFrame>,
    pub delta_rx: broadcast::Receiver<Arc<DaemonEventFrame>>,
    pub pending_snapshot_reset: Arc<AtomicBool>,
    pub topics: Vec<String>,
    pub session_id: Option<String>,
}

/// Dual-plane event bus guaranteeing lossless control delivery and sticky `SnapshotReset` on lag.
pub struct ChatEventBus {
    seq: AtomicU64,
    recent: Mutex<VecDeque<DaemonEventFrame>>,
    delta_tx: broadcast::Sender<Arc<DaemonEventFrame>>,
    control_subs: Mutex<Vec<ControlSubscriber>>,
}

impl Default for ChatEventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatEventBus {
    /// Creates an empty event bus.
    pub fn new() -> Self {
        let (delta_tx, _) = broadcast::channel(DELTA_BROADCAST_CAPACITY);
        Self {
            seq: AtomicU64::new(0),
            recent: Mutex::new(VecDeque::with_capacity(MAX_RECENT_CHAT_EVENTS)),
            delta_tx,
            control_subs: Mutex::new(Vec::new()),
        }
    }

    /// Returns the most recently allocated event sequence number.
    pub fn current_seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    /// Publishes one event into the ring buffer, control channels, and delta broadcast channel.
    pub fn publish(&self, topic: &str, payload_json: String) -> u64 {
        let is_control = is_control_event_payload(topic, &payload_json);
        let mut recent = self.recent.lock().ok();
        let seq = self.seq.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        let frame = DaemonEventFrame {
            seq,
            topic: topic.to_owned(),
            payload_json,
        };
        if let Some(ring) = recent.as_mut() {
            while ring.len() >= MAX_RECENT_CHAT_EVENTS {
                ring.pop_front();
            }
            ring.push_back(frame.clone());
        }
        drop(recent);

        if is_control {
            if let Ok(mut subs) = self.control_subs.lock() {
                subs.retain(|sub| {
                    if sub.tx.is_closed() {
                        return false;
                    }
                    if !matches_filter(&frame, &sub.topics, sub.session_id.as_deref()) {
                        return true;
                    }
                    match sub.tx.try_send(frame.clone()) {
                        Ok(()) => true,
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            sub.pending_snapshot_reset.store(true, Ordering::Release);
                            true
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => false,
                    }
                });
            }
        } else {
            let _ = self.delta_tx.send(Arc::new(frame));
        }
        seq
    }

    /// Publishes one typed [`ChatStreamEventKind`] under topic `"chat.stream"`.
    pub fn publish_chat_event(&self, event: &ChatStreamEventKind) -> u64 {
        let payload = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
        self.publish("chat.stream", payload)
    }

    /// Creates a `SnapshotReset` frame carrying the current sequence watermark.
    pub fn snapshot_reset_frame(&self, reason: &str) -> DaemonEventFrame {
        let seq = self.current_seq();
        let ev = ChatStreamEventKind::SnapshotReset {
            reason: reason.to_owned(),
            current_seq: seq,
        };
        DaemonEventFrame {
            seq,
            topic: "chat.stream".to_owned(),
            payload_json: serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_owned()),
        }
    }

    /// Checks whether a delta frame matches the subscriber's filters.
    pub fn matches(frame: &DaemonEventFrame, topics: &[String], session_id: Option<&str>) -> bool {
        matches_filter(frame, topics, session_id)
    }

    /// Registers a subscriber with both backlog replay and dual control/delta streams.
    pub fn subscribe(
        &self,
        last_seq: u64,
        topics: Vec<String>,
        session_id: Option<String>,
    ) -> ChatEventSubscription {
        let mut resync_required = false;
        let backlog = if let Ok(ring) = self.recent.lock() {
            if last_seq > 0
                && let Some(oldest) = ring.front()
                && oldest.seq > last_seq.saturating_add(1)
            {
                resync_required = true;
            }
            ring.iter()
                .filter(|ev| ev.seq > last_seq)
                .filter(|ev| matches_filter(ev, &topics, session_id.as_deref()))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        let (tx, control_rx) = mpsc::channel(CONTROL_CHANNEL_CAPACITY);
        let pending_snapshot_reset = Arc::new(AtomicBool::new(resync_required));
        if let Ok(mut subs) = self.control_subs.lock() {
            subs.retain(|s| !s.tx.is_closed());
            subs.push(ControlSubscriber {
                tx,
                topics: topics.clone(),
                session_id: session_id.clone(),
                pending_snapshot_reset: Arc::clone(&pending_snapshot_reset),
            });
        }
        let delta_rx = self.delta_tx.subscribe();
        ChatEventSubscription {
            backlog,
            resync_required,
            control_rx,
            delta_rx,
            pending_snapshot_reset,
            topics,
            session_id,
        }
    }
}
