//! Pure domain models, state projections, and executor-agnostic UI ↔ Runtime communication
//! contracts for ZephyrVox DesktopNative.
//!
//! This crate intentionally has zero dependency on `gpui-kit`, `tokio`, `zephyrvox-sdk`,
//! OS platform crates, or mock implementations.

pub mod model;
pub mod runtime;
