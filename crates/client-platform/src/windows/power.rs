//! Windows sleep/wake and network interface change monitor.
//!
//! Uses `PowerRegisterSuspendResumeNotification(DEVICE_NOTIFY_CALLBACK)` for modern standby and
//! S3 sleep/wake events alongside IP Helper `NotifyIpInterfaceChange` + `NotifyRouteChange2`
//! for interface/route handoffs, coalescing noisy bursts on a dedicated worker thread.

use crate::PlatformError;
use crate::power::{PowerNetworkEvent, PowerNetworkMonitor};
use crate::windows::win32::win32_error;
use client_core::runtime::EventSender;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HANDLE, NO_ERROR, WIN32_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
    NotifyIpInterfaceChange, NotifyRouteChange2,
};
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerRegisterSuspendResumeNotification,
    PowerUnregisterSuspendResumeNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND,
};

// Coalesce rapid IP interface / routing bursts during DHCP, Wi-Fi, or VPN handoffs.
const NETWORK_DEBOUNCE_WINDOW: Duration = Duration::from_millis(300);

// Suppress duplicate `PBT_APMRESUMEAUTOMATIC` + `PBT_APMRESUMESUSPEND` emissions for one wake.
const WAKE_DEDUP_WINDOW: Duration = Duration::from_millis(500);

/// Windows [`PowerNetworkMonitor`] backed by `powrprof.dll` suspend/resume callbacks and
/// `iphlpapi.dll` interface/route change notifications.
#[derive(Debug, Default)]
pub struct WindowsPowerNetworkMonitor {
    active: Mutex<Option<ActivePowerMonitor>>,
}

impl WindowsPowerNetworkMonitor {
    /// Creates an inactive [`WindowsPowerNetworkMonitor`].
    pub fn new() -> Self {
        Self::default()
    }
}

impl Drop for WindowsPowerNetworkMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl PowerNetworkMonitor for WindowsPowerNetworkMonitor {
    fn is_supported(&self) -> bool {
        true
    }

    fn start(&self, event_tx: EventSender<PowerNetworkEvent>) -> Result<(), PlatformError> {
        // Tear down any previous instance before registering fresh OS callbacks.
        self.shutdown();

        let monitor = ActivePowerMonitor::start(event_tx)?;
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(monitor);
        Ok(())
    }

    fn shutdown(&self) {
        let existing = self.active.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut monitor) = existing {
            monitor.stop();
        }
    }
}

// Thread-safe event coalescer separating OS callback threads from event dispatch.
#[derive(Debug)]
struct EventCoalescer {
    immediate: VecDeque<PowerNetworkEvent>,
    pending_network_deadline: Option<Instant>,
    last_wake_at: Option<Instant>,
    shutdown: bool,
}

impl EventCoalescer {
    fn new() -> Self {
        Self {
            immediate: VecDeque::new(),
            pending_network_deadline: None,
            last_wake_at: None,
            shutdown: false,
        }
    }

    // Records a power sleep transition and resets wake deduplication for the upcoming resume.
    fn push_sleep(&mut self) {
        if self.shutdown {
            return;
        }
        self.last_wake_at = None;
        self.immediate.push_back(PowerNetworkEvent::SystemWillSleep);
    }

    // Records a power resume transition while suppressing duplicate notifications in the same wake window.
    fn push_wake(&mut self, now: Instant) {
        if self.shutdown {
            return;
        }
        let is_duplicate = self
            .last_wake_at
            .is_some_and(|prev| now.saturating_duration_since(prev) < WAKE_DEDUP_WINDOW);
        if is_duplicate {
            return;
        }
        self.last_wake_at = Some(now);
        self.immediate.push_back(PowerNetworkEvent::SystemDidWake);
    }

    // Schedules or pushes forward the debounced `NetworkChanged` deadline.
    fn push_network_change(&mut self, now: Instant) {
        if self.shutdown {
            return;
        }
        self.pending_network_deadline = Some(now + NETWORK_DEBOUNCE_WINDOW);
    }

    // Pops ready events and returns the remaining wait duration until the next debounced network event.
    fn drain_ready(&mut self, now: Instant) -> (Vec<PowerNetworkEvent>, Option<Duration>) {
        if self.shutdown {
            self.immediate.clear();
            self.pending_network_deadline = None;
            return (Vec::new(), None);
        }

        let mut ready: Vec<PowerNetworkEvent> = self.immediate.drain(..).collect();
        let wait_duration = match self.pending_network_deadline {
            Some(deadline) if deadline <= now => {
                self.pending_network_deadline = None;
                ready.push(PowerNetworkEvent::NetworkChanged);
                None
            }
            Some(deadline) => Some(deadline.saturating_duration_since(now)),
            None => None,
        };
        (ready, wait_duration)
    }

    fn request_shutdown(&mut self) {
        self.shutdown = true;
        self.immediate.clear();
        self.pending_network_deadline = None;
    }
}

#[derive(Debug)]
struct MonitorShared {
    coalescer: Mutex<EventCoalescer>,
    wake_worker: Condvar,
}

impl MonitorShared {
    fn new() -> Self {
        Self {
            coalescer: Mutex::new(EventCoalescer::new()),
            wake_worker: Condvar::new(),
        }
    }

    fn record_sleep(&self) {
        let mut guard = self.coalescer.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_sleep();
        self.wake_worker.notify_one();
    }

    fn record_wake(&self) {
        let mut guard = self.coalescer.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_wake(Instant::now());
        self.wake_worker.notify_one();
    }

    fn record_network_change(&self) {
        let mut guard = self.coalescer.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_network_change(Instant::now());
        self.wake_worker.notify_one();
    }
}

// Active OS registration handles and debouncer worker owned by `WindowsPowerNetworkMonitor`.
#[derive(Debug)]
struct ActivePowerMonitor {
    shared: Arc<MonitorShared>,
    power_handle: HPOWERNOTIFY,
    iface_handle: HANDLE,
    route_handle: HANDLE,
    worker: Option<JoinHandle<()>>,
    stopped: bool,
}

// SAFETY: Win32 handles stored here are opaque registration tokens released synchronously during `stop()`.
unsafe impl Send for ActivePowerMonitor {}

impl ActivePowerMonitor {
    fn start(event_tx: EventSender<PowerNetworkEvent>) -> Result<Self, PlatformError> {
        let shared = Arc::new(MonitorShared::new());
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("zv-win-power".to_string())
            .spawn(move || run_coalescer_worker(worker_shared, event_tx))
            .map_err(|err| PlatformError::Native(format!("spawn power monitor worker: {err}")))?;

        let mut instance = Self {
            shared,
            power_handle: HPOWERNOTIFY::default(),
            iface_handle: HANDLE::default(),
            route_handle: HANDLE::default(),
            worker: Some(worker),
            stopped: false,
        };

        // Keep `shared` alive through `instance` until `stop()` unregisters every callback.
        let ctx_ptr = Arc::as_ptr(&instance.shared) as *mut c_void;

        // Register modern-standby and S3 suspend/resume callback.
        let subscribe = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(power_notify_callback),
            Context: ctx_ptr,
        };
        let mut raw_power_handle: *mut c_void = null_mut();
        // SAFETY: `subscribe` holds valid function pointer and `ctx_ptr` outlives `power_handle` registration.
        let power_err = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                HANDLE((&subscribe as *const DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS) as *mut c_void),
                &mut raw_power_handle,
            )
        };
        if power_err != NO_ERROR {
            instance.stop();
            return Err(win32_error(
                power_err,
                "PowerRegisterSuspendResumeNotification",
            ));
        }
        instance.power_handle = HPOWERNOTIFY(raw_power_handle as isize);

        // Register IPv4/IPv6 interface add/remove/link-state notifications.
        let mut iface_handle = HANDLE::default();
        // SAFETY: `ctx_ptr` remains valid until after `CancelMibChangeNotify2` completes in `stop()`.
        let iface_err = unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(ip_interface_change_callback),
                Some(ctx_ptr as *const c_void),
                false,
                &mut iface_handle,
            )
        };
        if iface_err != NO_ERROR {
            instance.stop();
            return Err(win32_error(iface_err, "NotifyIpInterfaceChange"));
        }
        instance.iface_handle = iface_handle;

        // Register IPv4/IPv6 routing table change notifications for VPN/gateway switches.
        let mut route_handle = HANDLE::default();
        // SAFETY: `ctx_ptr` remains valid until after `CancelMibChangeNotify2` completes in `stop()`.
        let route_err = unsafe {
            NotifyRouteChange2(
                AF_UNSPEC,
                Some(route_change_callback),
                ctx_ptr as *const c_void,
                false,
                &mut route_handle,
            )
        };
        if route_err != NO_ERROR {
            instance.stop();
            return Err(win32_error(route_err, "NotifyRouteChange2"));
        }
        instance.route_handle = route_handle;

        Ok(instance)
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;

        // Unregister OS callbacks first so Windows finishes any in-flight callback before `shared` drops.
        if !self.route_handle.is_invalid() {
            let handle = std::mem::take(&mut self.route_handle);
            // SAFETY: `handle` was created by `NotifyRouteChange2` and has not been cancelled yet.
            let _ = unsafe { CancelMibChangeNotify2(handle) };
        }
        if !self.iface_handle.is_invalid() {
            let handle = std::mem::take(&mut self.iface_handle);
            // SAFETY: `handle` was created by `NotifyIpInterfaceChange` and has not been cancelled yet.
            let _ = unsafe { CancelMibChangeNotify2(handle) };
        }
        if !self.power_handle.is_invalid() {
            let handle = std::mem::take(&mut self.power_handle);
            // SAFETY: `handle` was created by `PowerRegisterSuspendResumeNotification` and has not been unregistered yet.
            let _ = unsafe { PowerUnregisterSuspendResumeNotification(handle) };
        }

        // Stop the debouncer worker thread cleanly after callbacks are unregistered.
        {
            let mut guard = self
                .shared
                .coalescer
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.request_shutdown();
            self.shared.wake_worker.notify_one();
        }
        if let Some(worker) = self.worker.take()
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

impl Drop for ActivePowerMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

// Drains immediate power transitions and debounced network changes into `event_tx`.
fn run_coalescer_worker(shared: Arc<MonitorShared>, event_tx: EventSender<PowerNetworkEvent>) {
    let mut guard = shared.coalescer.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if guard.shutdown {
            break;
        }

        let (ready, wait_duration) = guard.drain_ready(Instant::now());
        if !ready.is_empty() {
            drop(guard);
            for event in ready {
                if !event_tx.send(event) {
                    return;
                }
            }
            guard = shared.coalescer.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }

        guard = match wait_duration {
            Some(duration) => {
                let (next, _) = shared
                    .wake_worker
                    .wait_timeout(guard, duration)
                    .unwrap_or_else(|e| e.into_inner());
                next
            }
            None => shared
                .wake_worker
                .wait(guard)
                .unwrap_or_else(|e| e.into_inner()),
        };
    }
}

// Callback invoked by `powrprof.dll` on power suspend and resume transitions.
unsafe extern "system" fn power_notify_callback(
    context: *const c_void,
    event_type: u32,
    _setting: *const c_void,
) -> u32 {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() {
            return;
        }
        // SAFETY: `context` points to `MonitorShared` kept alive until after `PowerUnregisterSuspendResumeNotification`.
        let shared = unsafe { &*(context as *const MonitorShared) };
        match event_type {
            PBT_APMSUSPEND => shared.record_sleep(),
            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => shared.record_wake(),
            _ => {}
        }
    }));
    WIN32_ERROR(0).0
}

// Callback invoked by `iphlpapi.dll` when an IP interface is added, removed, or changes parameters.
unsafe extern "system" fn ip_interface_change_callback(
    caller_context: *const c_void,
    _row: *const MIB_IPINTERFACE_ROW,
    _notification_type: MIB_NOTIFICATION_TYPE,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if caller_context.is_null() {
            return;
        }
        // SAFETY: `caller_context` points to `MonitorShared` kept alive until `CancelMibChangeNotify2` returns.
        let shared = unsafe { &*(caller_context as *const MonitorShared) };
        shared.record_network_change();
    }));
}

// Callback invoked by `iphlpapi.dll` when a routing table entry changes.
unsafe extern "system" fn route_change_callback(
    caller_context: *const c_void,
    _row: *const MIB_IPFORWARD_ROW2,
    _notification_type: MIB_NOTIFICATION_TYPE,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if caller_context.is_null() {
            return;
        }
        // SAFETY: `caller_context` points to `MonitorShared` kept alive until `CancelMibChangeNotify2` returns.
        let shared = unsafe { &*(caller_context as *const MonitorShared) };
        shared.record_network_change();
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_core::runtime::event_channel;

    #[test]
    fn coalescer_deduplicates_wake_bursts_and_resets_after_sleep() {
        let mut coalescer = EventCoalescer::new();
        let t0 = Instant::now();

        // Duplicate wake events inside the dedup window collapse to one `SystemDidWake`.
        coalescer.push_wake(t0);
        coalescer.push_wake(t0 + Duration::from_millis(80));
        let (events, wait) = coalescer.drain_ready(t0 + Duration::from_millis(100));
        assert_eq!(events, vec![PowerNetworkEvent::SystemDidWake]);
        assert_eq!(wait, None);

        // Entering sleep clears wake deduplication so the next wake fires immediately even soon after.
        coalescer.push_sleep();
        coalescer.push_wake(t0 + Duration::from_millis(120));
        let (events, _) = coalescer.drain_ready(t0 + Duration::from_millis(120));
        assert_eq!(
            events,
            vec![
                PowerNetworkEvent::SystemWillSleep,
                PowerNetworkEvent::SystemDidWake
            ]
        );
    }

    #[test]
    fn coalescer_debounces_network_bursts_and_honors_shutdown() {
        let mut coalescer = EventCoalescer::new();
        let t0 = Instant::now();

        coalescer.push_network_change(t0);
        coalescer.push_network_change(t0 + Duration::from_millis(100));
        let (events, wait) = coalescer.drain_ready(t0 + Duration::from_millis(200));
        assert!(events.is_empty());
        assert_eq!(wait, Some(Duration::from_millis(200)));

        // After the pushed-forward deadline expires, exactly one `NetworkChanged` is emitted.
        let (events, wait) = coalescer.drain_ready(t0 + Duration::from_millis(400));
        assert_eq!(events, vec![PowerNetworkEvent::NetworkChanged]);
        assert_eq!(wait, None);

        // Shutdown clears any queued pending notifications.
        coalescer.push_network_change(t0 + Duration::from_millis(500));
        coalescer.request_shutdown();
        let (events, wait) = coalescer.drain_ready(t0 + Duration::from_secs(2));
        assert!(events.is_empty());
        assert_eq!(wait, None);
    }

    #[test]
    fn windows_power_monitor_starts_and_shuts_down_cleanly() {
        let monitor = WindowsPowerNetworkMonitor::new();
        assert!(monitor.is_supported());

        let (tx, _rx) = event_channel();
        monitor
            .start(tx)
            .expect("register Win32 power/network hooks");
        monitor.shutdown();
        monitor.shutdown();
    }
}
