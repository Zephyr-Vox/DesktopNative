//! OS sleep/wake and network interface change notifications for proactive WS/UDP recovery.

use crate::PlatformError;
use client_core::runtime::EventSender;

/// Host lifecycle event that affects live WebSocket and UDP voice reachability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerNetworkEvent {
    /// OS is entering suspend/sleep state.
    SystemWillSleep,
    /// OS resumed from suspend/sleep (triggers immediate WS reconnect & UDP migration).
    SystemDidWake,
    /// Primary network route or IP address changed (Wi-Fi/VPN/Ethernet handoff).
    NetworkChanged,
}

/// Platform capability monitoring host sleep/wake and network interface transitions.
///
/// Platform agents implement this trait for:
/// - **Windows**: `WM_POWERBROADCAST` (`PBT_APMRESUMEAUTOMATIC`) + `NotifyIpInterfaceChange`
/// - **macOS**: `NSWorkspaceDidWakeNotification` + `NWPathMonitor`
/// - **Linux**: `org.freedesktop.login1.Manager::PrepareForSleep` + Netlink `RTMGRP_IPV4_ROUTE`
///
/// `client-runtime` subscribes to these events to call `client.reconnect_now()` and
/// `voice_session.trigger_migration()` immediately without waiting for liveness timeouts.
pub trait PowerNetworkMonitor: Send + Sync + 'static {
    /// Returns `true` when OS power/network monitoring is active.
    fn is_supported(&self) -> bool;

    /// Starts observing OS power and network transitions, pushing events into `event_tx`.
    fn start(&self, event_tx: EventSender<PowerNetworkEvent>) -> Result<(), PlatformError>;

    /// Stops any background OS observer thread or callback registration.
    fn shutdown(&self);
}

/// Default no-op [`PowerNetworkMonitor`] used until platform agents wire native OS observers.
#[derive(Debug, Default)]
pub struct NoopPowerNetworkMonitor;

impl PowerNetworkMonitor for NoopPowerNetworkMonitor {
    fn is_supported(&self) -> bool {
        false
    }

    fn start(&self, _event_tx: EventSender<PowerNetworkEvent>) -> Result<(), PlatformError> {
        Ok(())
    }

    fn shutdown(&self) {}
}
