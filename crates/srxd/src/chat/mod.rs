//! Live chat execution spine (`CHAT_STREAM_V1`, `0x0099`, `0x0380..=0x0387`, lossless `0x00CE`).

pub mod backends;
pub mod dispatch;
pub mod events;
pub mod revert;

pub use backends::list_chat_backends;
pub use dispatch::ChatSpineState;
pub use events::{ChatEventBus, ChatEventSubscription, is_control_event_payload};
pub use revert::handle_live_chat_revert;
