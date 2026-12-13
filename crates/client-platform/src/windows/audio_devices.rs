//! Windows WASAPI audio endpoint enumeration and `IMMNotificationClient` hot-plug watcher.
//!
//! Enumerates active `eCapture` / `eRender` endpoints via a thread-local COM `IMMDeviceEnumerator`
//! with `DEVPKEY_Device_FriendlyName` / `DEVPKEY_Device_DeviceDesc` fallback, emits `cpal`-compatible
//! `"wasapi:{endpoint_id}"` identifiers for seamless future `AudioKit` interoperability, and
//! monitors OS plug/unplug, state transitions, friendly-name edits, and default-device changes on a
//! dedicated MTA worker thread.

use crate::PlatformError;
use crate::audio_devices::{
    AudioDeviceEnumerator, AudioDeviceInventory, RawAudioEndpoint, build_audio_device_inventory,
};
use client_core::runtime::EventSender;
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName};
use windows::Win32::Foundation::{DEVPROPKEY, PROPERTYKEY, RPC_E_CHANGED_MODE};
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator,
    IMMEndpoint, IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, eAll,
    eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::core::{Interface, PCWSTR, PWSTR, implement};

/// Debounces multi-endpoint USB/Bluetooth plug or role-switch bursts into one re-scan.
const DEVICE_CHANGE_DEBOUNCE: Duration = Duration::from_millis(180);

const PKEY_FRIENDLY_NAME: PROPERTYKEY = devpropkey_to_property_key(DEVPKEY_Device_FriendlyName);
const PKEY_DEVICE_DESC: PROPERTYKEY = devpropkey_to_property_key(DEVPKEY_Device_DeviceDesc);

const fn devpropkey_to_property_key(key: DEVPROPKEY) -> PROPERTYKEY {
    PROPERTYKEY {
        fmtid: key.fmtid,
        pid: key.pid,
    }
}

/// Windows [`AudioDeviceEnumerator`] backed by CoreAudio `IMMDeviceEnumerator` and
/// `IMMNotificationClient` hot-plug events.
#[derive(Debug, Default)]
pub struct WindowsAudioDeviceEnumerator {
    watcher: Mutex<Option<ActiveAudioDeviceWatcher>>,
}

impl WindowsAudioDeviceEnumerator {
    /// Creates an inactive [`WindowsAudioDeviceEnumerator`].
    pub fn new() -> Self {
        Self::default()
    }
}

impl Drop for WindowsAudioDeviceEnumerator {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl AudioDeviceEnumerator for WindowsAudioDeviceEnumerator {
    fn is_supported(&self) -> bool {
        true
    }

    fn list_devices(&self) -> Result<AudioDeviceInventory, PlatformError> {
        let _com = ComMtaGuard::enter()?;
        let enumerator = create_device_enumerator()?;
        enumerate_with(&enumerator)
    }

    fn start_watcher(
        &self,
        changes_tx: EventSender<AudioDeviceInventory>,
    ) -> Result<(), PlatformError> {
        self.shutdown();
        let active = ActiveAudioDeviceWatcher::start(changes_tx)?;
        let mut guard = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(active);
        Ok(())
    }

    fn shutdown(&self) {
        let existing = self
            .watcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut watcher) = existing {
            watcher.stop();
        }
    }
}

// Initializes COM MTA on the calling thread when needed without disrupting existing STA threads.
struct ComMtaGuard(bool);

impl ComMtaGuard {
    fn enter() -> Result<Self, PlatformError> {
        // SAFETY: Initializes COM apartment for the current thread; `RPC_E_CHANGED_MODE` means an
        // apartment already exists on this thread and must not be paired with `CoUninitialize`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(PlatformError::Native(format!(
                "CoInitializeEx(COINIT_MULTITHREADED): {}",
                windows::core::Error::from_hresult(hr)
            )))
        }
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances a successful `CoInitializeEx` call on this exact thread.
            unsafe { CoUninitialize() };
        }
    }
}

// Frees COM-allocated UTF-16 strings returned by `IMMDevice::GetId`.
struct CoTaskMemPwstr(PWSTR);

impl Drop for CoTaskMemPwstr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by COM task memory via `IMMDevice::GetId`.
            unsafe { CoTaskMemFree(Some(self.0.0 as *const c_void)) };
        }
    }
}

// Clears `PROPVARIANT` allocations deterministically across early returns.
struct OwnedPropVariant(PROPVARIANT);

impl Drop for OwnedPropVariant {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an initialized `PROPVARIANT` returned by `IPropertyStore::GetValue`.
        let _ = unsafe { PropVariantClear(&mut self.0) };
    }
}

fn create_device_enumerator() -> Result<IMMDeviceEnumerator, PlatformError> {
    // SAFETY: Caller has initialized COM on the active thread.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|err| {
        PlatformError::Native(format!("CoCreateInstance(MMDeviceEnumerator): {err}"))
    })
}

fn enumerate_with(enumerator: &IMMDeviceEnumerator) -> Result<AudioDeviceInventory, PlatformError> {
    let default_input = read_default_endpoint_id(enumerator, eCapture);
    let default_output = read_default_endpoint_id(enumerator, eRender);

    // SAFETY: `eAll` + `DEVICE_STATE_ACTIVE` matches `cpal`'s WASAPI endpoint collection.
    let collection = unsafe { enumerator.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE) }
        .map_err(|err| PlatformError::Native(format!("EnumAudioEndpoints: {err}")))?;
    // SAFETY: `collection` is a valid `IMMDeviceCollection`.
    let count = unsafe { collection.GetCount() }
        .map_err(|err| PlatformError::Native(format!("IMMDeviceCollection::GetCount: {err}")))?;

    let mut raw = Vec::with_capacity(count as usize);
    for idx in 0..count {
        // SAFETY: Index is strictly `< count`; transient unplug errors skip cleanly.
        let Ok(device) = (unsafe { collection.Item(idx) }) else {
            continue;
        };
        let Some(raw_id) = read_device_raw_id(&device) else {
            continue;
        };
        let Some(flow) = read_device_flow(&device) else {
            continue;
        };
        let Some(name) = read_device_friendly_name(&device) else {
            continue;
        };

        raw.push(RawAudioEndpoint {
            id: format!("wasapi:{raw_id}"),
            name,
            is_input: flow == eCapture,
            is_output: flow == eRender,
            is_default_input: flow == eCapture && default_input.as_deref() == Some(raw_id.as_str()),
            is_default_output: flow == eRender
                && default_output.as_deref() == Some(raw_id.as_str()),
        });
    }

    Ok(build_audio_device_inventory(raw))
}

fn read_default_endpoint_id(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
    // SAFETY: Queries default console endpoint (`ERROR_NOT_FOUND` yields `None`).
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }.ok()?;
    read_device_raw_id(&device)
}

fn read_device_raw_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: `GetId` allocates a NUL-terminated UTF-16 ID freed by `CoTaskMemPwstr`.
    let pwstr = unsafe { device.GetId() }.ok()?;
    let guard = CoTaskMemPwstr(pwstr);
    // SAFETY: `guard.0` stays valid until `guard` drops.
    let raw = unsafe { guard.0.to_string() }.ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn read_device_flow(device: &IMMDevice) -> Option<EDataFlow> {
    let endpoint: IMMEndpoint = device.cast().ok()?;
    // SAFETY: Valid `IMMEndpoint` cast from `IMMDevice`.
    unsafe { endpoint.GetDataFlow() }.ok()
}

fn read_device_friendly_name(device: &IMMDevice) -> Option<String> {
    // SAFETY: Opens read-only property store on active audio endpoint.
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
    read_property_string(&store, &PKEY_FRIENDLY_NAME)
        .or_else(|| read_property_string(&store, &PKEY_DEVICE_DESC))
}

fn read_property_string(
    store: &windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore,
    key: *const PROPERTYKEY,
) -> Option<String> {
    // SAFETY: `key` points to a `'static` constant `PROPERTYKEY`.
    let prop = OwnedPropVariant(unsafe { store.GetValue(key) }.ok()?);
    // SAFETY: Reads variant tag and `pwszVal` union field while `prop` owns the allocation.
    unsafe {
        if prop.0.Anonymous.Anonymous.vt != VT_LPWSTR {
            return None;
        }
        let pwstr = prop.0.Anonymous.Anonymous.Anonymous.pwszVal;
        if pwstr.is_null() {
            return None;
        }
        let text = pwstr.to_string().ok()?;
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }
}

#[derive(Debug, Default)]
struct WatcherWakeState {
    dirty: bool,
    deadline: Option<Instant>,
    shutdown: bool,
}

#[derive(Debug)]
struct WatcherShared {
    state: Mutex<WatcherWakeState>,
    cvar: Condvar,
}

impl WatcherShared {
    fn new() -> Self {
        Self {
            state: Mutex::new(WatcherWakeState::default()),
            cvar: Condvar::new(),
        }
    }

    fn mark_dirty(&self, now: Instant) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.shutdown {
            st.dirty = true;
            st.deadline = Some(now + DEVICE_CHANGE_DEBOUNCE);
            self.cvar.notify_one();
        }
    }

    fn request_shutdown(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.shutdown = true;
        st.dirty = false;
        st.deadline = None;
        self.cvar.notify_all();
    }
}

#[implement(IMMNotificationClient)]
struct EndpointNotificationClient {
    wake: Arc<WatcherShared>,
}

impl IMMNotificationClient_Impl for EndpointNotificationClient_Impl {
    fn OnDeviceStateChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _dwnewstate: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        self.wake.mark_dirty(Instant::now());
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        self.wake.mark_dirty(Instant::now());
        Ok(())
    }

    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        self.wake.mark_dirty(Instant::now());
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        _flow: EDataFlow,
        role: ERole,
        _pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows::core::Result<()> {
        if role == eConsole {
            self.wake.mark_dirty(Instant::now());
        }
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        if is_relevant_property_key(key) {
            self.wake.mark_dirty(Instant::now());
        }
        Ok(())
    }
}

fn is_relevant_property_key(key: &PROPERTYKEY) -> bool {
    *key == PKEY_FRIENDLY_NAME || *key == PKEY_DEVICE_DESC
}

#[derive(Debug)]
struct ActiveAudioDeviceWatcher {
    wake: Arc<WatcherShared>,
    worker: Option<JoinHandle<()>>,
}

impl ActiveAudioDeviceWatcher {
    fn start(changes_tx: EventSender<AudioDeviceInventory>) -> Result<Self, PlatformError> {
        let wake = Arc::new(WatcherShared::new());
        let worker_wake = Arc::clone(&wake);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), PlatformError>>(1);

        let worker = thread::Builder::new()
            .name("zv-win-audio-dev".to_string())
            .spawn(move || {
                run_audio_device_watcher(worker_wake, changes_tx, ready_tx);
            })
            .map_err(|err| PlatformError::Native(format!("spawn audio device watcher: {err}")))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                wake,
                worker: Some(worker),
            }),
            Ok(Err(err)) => {
                wake.request_shutdown();
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                wake.request_shutdown();
                let _ = worker.join();
                Err(PlatformError::Native(
                    "audio device watcher terminated during initialization".into(),
                ))
            }
        }
    }

    fn stop(&mut self) {
        self.wake.request_shutdown();
        if let Some(worker) = self.worker.take()
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

fn run_audio_device_watcher(
    wake: Arc<WatcherShared>,
    changes_tx: EventSender<AudioDeviceInventory>,
    ready_tx: mpsc::SyncSender<Result<(), PlatformError>>,
) {
    let _com = match ComMtaGuard::enter() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let enumerator = match create_device_enumerator() {
        Ok(enumerator) => enumerator,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let client: IMMNotificationClient = EndpointNotificationClient {
        wake: Arc::clone(&wake),
    }
    .into();

    // SAFETY: `enumerator` and `client` stay alive on this MTA thread until unregistered on exit.
    if let Err(err) = unsafe { enumerator.RegisterEndpointNotificationCallback(&client) } {
        let _ = ready_tx.send(Err(PlatformError::Native(format!(
            "RegisterEndpointNotificationCallback: {err}"
        ))));
        return;
    }

    let mut prev_inventory = enumerate_with(&enumerator).ok();
    let _ = ready_tx.send(Ok(()));

    loop {
        let should_enumerate = {
            let mut st = wake.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.shutdown {
                    break false;
                }
                if st.dirty {
                    let now = Instant::now();
                    match st.deadline {
                        Some(deadline) if deadline > now => {
                            let wait = deadline.saturating_duration_since(now);
                            let (next_st, _) = wake
                                .cvar
                                .wait_timeout(st, wait)
                                .unwrap_or_else(|e| e.into_inner());
                            st = next_st;
                        }
                        _ => {
                            st.dirty = false;
                            st.deadline = None;
                            break true;
                        }
                    }
                } else {
                    st = wake.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
                }
            }
        };

        if !should_enumerate {
            break;
        }

        if let Ok(next_inventory) = enumerate_with(&enumerator)
            && prev_inventory.as_ref() != Some(&next_inventory)
        {
            prev_inventory = Some(next_inventory.clone());
            changes_tx.send(next_inventory);
        }
    }

    // SAFETY: Unregisters on the same MTA thread without holding `wake.state`, preventing callback deadlocks.
    let _ = unsafe { enumerator.UnregisterEndpointNotificationCallback(&client) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_core::model::AudioDeviceKind;
    use client_core::runtime::event_channel;
    use std::str::FromStr as _;

    #[test]
    fn windows_enumerator_lists_valid_cpal_compatible_endpoints() {
        use cpal::traits::{DeviceTrait as _, HostTrait as _};
        use std::collections::BTreeMap;

        let enumerator = WindowsAudioDeviceEnumerator::new();
        assert!(enumerator.is_supported());

        let inventory = enumerator.list_devices().expect("list windows devices");
        assert!(!inventory.inputs.is_empty());
        assert!(!inventory.outputs.is_empty());
        assert_eq!(inventory.inputs[0].id, "default");
        assert_eq!(
            inventory.inputs[0].kind,
            AudioDeviceKind::SystemDefaultInput
        );
        assert_eq!(inventory.outputs[0].id, "default");
        assert_eq!(
            inventory.outputs[0].kind,
            AudioDeviceKind::SystemDefaultOutput
        );

        let mut win_inputs = BTreeMap::new();
        for dev in inventory.inputs.iter().skip(1) {
            assert_eq!(dev.kind, AudioDeviceKind::Hardware);
            assert!(dev.id.starts_with("wasapi:"), "unexpected id: {}", dev.id);
            assert!(!dev.raw_name.trim().is_empty());
            let parsed = cpal::DeviceId::from_str(&dev.id)
                .expect("device id must parse cleanly as cpal::DeviceId");
            assert_eq!(parsed.host(), cpal::HostId::Wasapi);
            win_inputs.insert(dev.id.clone(), dev.raw_name.clone());
        }

        let mut win_outputs = BTreeMap::new();
        for dev in inventory.outputs.iter().skip(1) {
            assert_eq!(dev.kind, AudioDeviceKind::Hardware);
            assert!(dev.id.starts_with("wasapi:"), "unexpected id: {}", dev.id);
            assert!(!dev.raw_name.trim().is_empty());
            let parsed = cpal::DeviceId::from_str(&dev.id)
                .expect("device id must parse cleanly as cpal::DeviceId");
            assert_eq!(parsed.host(), cpal::HostId::Wasapi);
            win_outputs.insert(dev.id.clone(), dev.raw_name.clone());
        }

        // Cross-check live OS endpoints against `cpal` (the exact backend `AudioKit` uses).
        if let Ok(devices) = cpal::default_host().devices() {
            let mut cpal_inputs = BTreeMap::new();
            let mut cpal_outputs = BTreeMap::new();
            for dev in devices {
                let (Ok(id), Ok(desc)) = (dev.id(), dev.description()) else {
                    continue;
                };
                let name = desc.name().trim().to_owned();
                if name.is_empty() {
                    continue;
                }
                if desc.supports_input() {
                    cpal_inputs.insert(id.to_string(), name.clone());
                }
                if desc.supports_output() {
                    cpal_outputs.insert(id.to_string(), name);
                }
            }
            assert_eq!(win_inputs, cpal_inputs);
            assert_eq!(win_outputs, cpal_outputs);
        }
    }

    #[test]
    fn windows_watcher_starts_and_shuts_down_cleanly() {
        let enumerator = WindowsAudioDeviceEnumerator::new();
        let (tx, _rx) = event_channel();
        enumerator.start_watcher(tx).expect("start watcher");
        enumerator.shutdown();
        enumerator.shutdown();
    }

    #[test]
    fn property_key_filter_allows_name_edits_and_ignores_unrelated_keys() {
        assert!(is_relevant_property_key(&PKEY_FRIENDLY_NAME));
        assert!(is_relevant_property_key(&PKEY_DEVICE_DESC));
        let unrelated = PROPERTYKEY {
            fmtid: PKEY_FRIENDLY_NAME.fmtid,
            pid: 9999,
        };
        assert!(!is_relevant_property_key(&unrelated));
    }
}
