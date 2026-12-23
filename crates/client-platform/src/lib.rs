//! OS-agnostic desktop platform capability framework for ZephyrVox DesktopNative.
//!
//! Isolates all non-GUI operating system capabilities (storage paths, credential storage,
//! system tray, global hotkeys, audio input/output endpoint enumeration, desktop audio window
//! enumeration, activity detection, sleep/wake & network monitoring, desktop notifications, and
//! login autostart) behind object-safe traits with safe cross-platform defaults.
//!
//! This crate intentionally has **zero dependency on `gpui-kit`, `tokio`, or `zephyrvox-sdk`**,
//! enabling platform-specific agents (`windows`, `macos`, `linux`) to fill in native OS
//! implementations independently without modifying `client-core`, `client-runtime`, or the UI shell.

pub mod activity;
pub mod audio_devices;
pub mod autostart;
pub mod console;
pub mod desktop_capture;
pub mod hotkeys;
pub mod notifications;
pub mod power;
pub mod resources;
pub mod secrets;
pub mod shell;
pub mod single_instance;
pub mod storage;
pub mod tray;
pub mod uninstall;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

pub use activity::{
    ActivityDetector, ActivitySignal, ActivitySnapshot, ForegroundGameObservation,
    MediaListeningObservation, MediaPlaybackState, NoopActivityDetector,
};
#[cfg(not(target_os = "windows"))]
pub use audio_devices::CpalAudioDeviceEnumerator;
pub use audio_devices::{AudioDeviceEnumerator, AudioDeviceInventory, StubAudioDeviceEnumerator};
pub use autostart::{AutostartManager, NoopAutostartManager};
pub use console::{
    apply_hide_startup_console, is_startup_console_control_supported,
    set_desired_hide_startup_console, sync_hide_startup_console,
};
pub use desktop_capture::{
    DesktopCaptureCapabilities, DesktopCaptureEnumerator, StubDesktopCaptureEnumerator,
};
pub use hotkeys::{GlobalHotkeyService, HotkeyBindings, HotkeyEvent, NoopHotkeyService};
pub use notifications::{
    DesktopNotification, DesktopNotificationService, NoopNotificationService, NotificationUrgency,
};
pub use power::{NoopPowerNetworkMonitor, PowerNetworkEvent, PowerNetworkMonitor};
pub use resources::{RESOURCES_DIR_ENV, resolve_resource_file, resource_root_candidates};
pub use secrets::{
    FileSecretStore, MemorySecretStore, SecretStore, StoredTokenPair, StoredZephyrPassSession,
};
pub use shell::{open_path, open_url};
pub use single_instance::{
    SingleInstanceAcquire, SingleInstanceActivation, SingleInstanceGuard, SingleInstanceScope,
    acquire_single_instance,
};
pub use storage::{
    APP_DIR_NAME, AppDirectories, DefaultStoragePaths, FixedStoragePaths, StoragePaths,
    write_file_atomic,
};
pub use tray::{NoopSystemTray, SystemTray, TrayAction, TrayLabels, TrayState};
pub use uninstall::cleanup_all_user_data_and_registry;

use std::path::Path;
use std::sync::Arc;
use thiserror::Error;

/// Unified error type returned by platform capability implementations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PlatformError {
    /// Capability is not implemented or unavailable on the active OS session.
    #[error("platform capability unsupported: {0}")]
    Unsupported(&'static str),
    /// Failed to resolve standard OS directories.
    #[error("storage directory error: {0}")]
    Storage(String),
    /// Failed to access or parse persistent credentials.
    #[error("secret store error: {0}")]
    SecretStore(String),
    /// General OS I/O error.
    #[error("platform I/O error: {0}")]
    Io(String),
    /// Native OS API call returned an error.
    #[error("native platform error: {0}")]
    Native(String),
}

/// Aggregated set of OS platform capabilities injected into `client-runtime` and the desktop host.
#[derive(Clone)]
pub struct PlatformBundle {
    /// OS config/data/cache path resolver.
    pub storage: Arc<dyn StoragePaths>,
    /// Persistent per-server credential store (`FileSecretStore` by default).
    pub secrets: Arc<dyn SecretStore>,
    /// Native OS system tray backend (`NoopSystemTray` until platform agent implements it).
    pub tray: Arc<dyn SystemTray>,
    /// Global OS keyboard shortcut backend (`NoopHotkeyService` until implemented).
    pub hotkeys: Arc<dyn GlobalHotkeyService>,
    /// OS microphone/speaker hardware endpoint enumerator and hot-plug watcher (`StubAudioDeviceEnumerator` by default).
    pub audio_devices: Arc<dyn AudioDeviceEnumerator>,
    /// Running audio window / desktop loopback enumerator (`StubDesktopCaptureEnumerator` by default).
    pub desktop_capture: Arc<dyn DesktopCaptureEnumerator>,
    /// Foreground game/application activity detector (`NoopActivityDetector` until implemented).
    pub activity: Arc<dyn ActivityDetector>,
    /// System sleep/wake and network interface change monitor (`NoopPowerNetworkMonitor` until implemented).
    pub power: Arc<dyn PowerNetworkMonitor>,
    /// Native OS notification dispatcher (`NoopNotificationService` until implemented).
    pub notifications: Arc<dyn DesktopNotificationService>,
    /// Login autostart manager (`NoopAutostartManager` until implemented).
    pub autostart: Arc<dyn AutostartManager>,
}

impl PlatformBundle {
    /// Constructs the [`PlatformBundle`] for the current operating system using
    /// [`DefaultStoragePaths`].
    pub fn for_current_os() -> Self {
        let storage: Arc<dyn StoragePaths> = Arc::new(DefaultStoragePaths);
        #[cfg(target_os = "windows")]
        {
            windows::build_bundle(storage)
        }
        #[cfg(target_os = "macos")]
        {
            macos::build_bundle(storage)
        }
        #[cfg(target_os = "linux")]
        {
            linux::build_bundle(storage)
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Self::with_defaults(storage)
        }
    }

    /// Constructs a baseline [`PlatformBundle`] using `storage` plus working file-backed secret
    /// storage and safe no-op fallbacks for unimplemented OS capabilities.
    pub fn with_defaults(storage: Arc<dyn StoragePaths>) -> Self {
        let secrets: Arc<dyn SecretStore> = match storage.directories() {
            Ok(dirs) => Arc::new(FileSecretStore::new(dirs.credentials_file())),
            Err(err) => {
                tracing::warn!(
                    target: "client_platform",
                    %err,
                    "unable to resolve OS data directory; falling back to in-memory secret store"
                );
                Arc::new(MemorySecretStore::new())
            }
        };
        Self {
            storage,
            secrets,
            tray: Arc::new(NoopSystemTray),
            hotkeys: Arc::new(NoopHotkeyService),
            audio_devices: Arc::new(StubAudioDeviceEnumerator),
            desktop_capture: Arc::new(StubDesktopCaptureEnumerator),
            activity: Arc::new(NoopActivityDetector),
            power: Arc::new(NoopPowerNetworkMonitor),
            notifications: Arc::new(NoopNotificationService),
            autostart: Arc::new(NoopAutostartManager),
        }
    }

    /// Constructs an isolated [`PlatformBundle`] anchored under `temp_root` with an in-memory
    /// secret store for deterministic automated tests.
    pub fn for_testing(temp_root: impl AsRef<Path>) -> Self {
        Self {
            storage: Arc::new(FixedStoragePaths::new(temp_root)),
            secrets: Arc::new(MemorySecretStore::new()),
            tray: Arc::new(NoopSystemTray),
            hotkeys: Arc::new(NoopHotkeyService),
            audio_devices: Arc::new(StubAudioDeviceEnumerator),
            desktop_capture: Arc::new(StubDesktopCaptureEnumerator),
            activity: Arc::new(NoopActivityDetector),
            power: Arc::new(NoopPowerNetworkMonitor),
            notifications: Arc::new(NoopNotificationService),
            autostart: Arc::new(NoopAutostartManager),
        }
    }

    /// Shuts down all background platform listeners cleanly on process exit.
    pub fn shutdown_all(&self) {
        self.tray.shutdown();
        self.shutdown_runtime_listeners();
    }

    /// Shuts down backend runtime listeners owned by [`client_core::runtime::ClientRuntime`]
    /// implementations, leaving desktop-shell services (`SystemTray` and `GlobalHotkeyService`)
    /// to the window host.
    pub fn shutdown_runtime_listeners(&self) {
        self.audio_devices.shutdown();
        self.desktop_capture.shutdown();
        self.activity.shutdown();
        self.power.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("zephyrvox-platform-test-{name}-{nanos}"))
    }

    #[test]
    fn file_secret_store_round_trips_and_redacts_debug_output() {
        let root = unique_temp_dir("secrets");
        let cred_path = root.join("data").join("credentials.json");
        let store = FileSecretStore::new(cred_path.clone());

        let pair = StoredTokenPair {
            access_token: "super-secret-access-token".into(),
            refresh_token: "super-secret-refresh-token".into(),
            access_expires_in_ms: 900_000,
            access_expires_at: 1_900_000_000_000,
            server_time: 1_899_999_000_000,
        };
        let debug_repr = format!("{pair:?}");
        assert!(!debug_repr.contains("super-secret-access-token"));
        assert!(!debug_repr.contains("super-secret-refresh-token"));

        assert_eq!(store.load_tokens("srv-1").expect("load empty"), None);
        store.save_tokens("srv-1", &pair).expect("save tokens");
        assert_eq!(
            store.load_tokens("srv-1").expect("load saved"),
            Some(pair.clone())
        );

        store.clear_tokens("srv-1").expect("clear tokens");
        assert_eq!(store.load_tokens("srv-1").expect("load cleared"), None);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn testing_bundle_exposes_safe_defaults() {
        let root = unique_temp_dir("bundle");
        let bundle = PlatformBundle::for_testing(&root);
        let dirs = bundle.storage.directories().expect("resolve fixed dirs");
        assert!(dirs.config_dir.starts_with(&root));
        assert!(!bundle.tray.is_supported());
        assert!(!bundle.hotkeys.is_supported());
        assert!(!bundle.audio_devices.is_supported());
        assert!(!bundle.activity.is_supported());
        assert!(!bundle.power.is_supported());
        assert!(!bundle.notifications.is_supported());
        assert!(!bundle.autostart.is_supported());
        assert_eq!(bundle.desktop_capture.primary_sources().len(), 1);
        bundle.shutdown_all();
    }
}
