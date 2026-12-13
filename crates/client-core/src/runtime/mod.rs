//! Runtime ↔ UI Shell communication framework.
//!
//! Defines the executor-agnostic async channels, immutable snapshot/telemetry event streams,
//! and [`ClientRuntime`] / [`DebugRuntime`] traits separating the GPUI UI Shell from concrete
//! runtime implementations (`SdkRuntime` or `MockRuntime`).

pub mod channel;
pub mod events;
pub mod handle;

pub use channel::{
    BoxFuture, EventReceiver, EventSender, OneshotReceiver, OneshotSender, WatchReceiver,
    WatchSender, event_channel, oneshot, watch_channel,
};
pub use events::{AdminCacheInvalidation, LocalAudioCommand, RuntimeEvent, VoiceTelemetry};
pub use handle::{ClientRuntime, DebugRuntime, RuntimeChannels, RuntimeHandle};
