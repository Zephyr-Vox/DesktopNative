//! Atomic persistence for saved community server profiles (`servers.json`) and client-local
//! application preferences (`settings.json`).

use client_core::model::{ActivityPrivacy, ClientSettings, ServerCard};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::runtime::Handle as TokioHandle;
use tokio::sync::Notify;
use zephyrvox_sdk::transport::http::generate_idempotency_key;

/// Current on-disk JSON schema version for `servers.json`.
const REGISTRY_VERSION: u32 = 1;

/// Current on-disk JSON schema version for `settings.json`.
const SETTINGS_VERSION: u32 = 1;

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// One saved server entry stored in `servers.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedServerEntry {
    /// Stable local profile identifier (`srv-<hex>`).
    pub id: String,
    /// Last known server display name (updated from `/api/v1/metadata` and snapshots).
    #[serde(default)]
    pub display_name: Option<String>,
    /// Connection card including pinned SPKI fingerprint when using TLS.
    pub card: ServerCard,
    /// Per-server auto-detected activity visibility preference.
    #[serde(default)]
    pub activity_privacy: ActivityPrivacy,
}

/// Complete persisted client registry stored in `servers.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedRegistry {
    /// On-disk schema version.
    #[serde(default = "default_registry_version")]
    pub version: u32,
    /// Stable per-installation device identifier for multi-device login and voice authority.
    pub device_id: String,
    /// Ordered list of saved community servers.
    #[serde(default)]
    pub servers: Vec<PersistedServerEntry>,
}

/// Complete persisted client-local settings envelope stored in `settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedSettings {
    /// On-disk schema version.
    #[serde(default = "default_settings_version")]
    pub version: u32,
    /// Client-local appearance, close behavior, audio, and per-server user mix preferences.
    #[serde(default)]
    pub settings: ClientSettings,
}

impl Default for PersistedSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            settings: ClientSettings::default(),
        }
    }
}

const fn default_registry_version() -> u32 {
    REGISTRY_VERSION
}

const fn default_settings_version() -> u32 {
    SETTINGS_VERSION
}

/// Generates a fresh cryptographically random device identifier (`dev-<32-hex>`).
pub fn generate_device_id() -> String {
    let raw = generate_idempotency_key();
    let suffix = raw.strip_prefix("zv-").unwrap_or(&raw);
    format!("dev-{suffix}")
}

/// Generates a fresh cryptographically random local server profile ID (`srv-<32-hex>`).
pub fn generate_server_id() -> String {
    let raw = generate_idempotency_key();
    let suffix = raw.strip_prefix("zv-").unwrap_or(&raw);
    format!("srv-{suffix}")
}

/// Atomically writes raw `bytes` to `path` via a unique sibling temp file and rename.
pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("create directory {}: {err}", parent.display()))?;
    }
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    let tmp_path = path.with_file_name(format!(".{file_name}.{pid}.{seq}.tmp"));

    std::fs::write(&tmp_path, bytes)
        .map_err(|err| format!("write {}: {err}", tmp_path.display()))?;

    #[cfg(windows)]
    {
        if std::fs::rename(&tmp_path, path).is_err() {
            // Windows `MoveFile` fails when the target file already exists; remove and retry.
            let _ = std::fs::remove_file(path);
            if let Err(err) = std::fs::rename(&tmp_path, path) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(format!(
                    "rename {} -> {}: {err}",
                    tmp_path.display(),
                    path.display()
                ));
            }
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        std::fs::rename(&tmp_path, path).map_err(|err| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("rename {} -> {}: {err}", tmp_path.display(), path.display())
        })
    }
}

/// Loads `servers.json` from `path`, creating an empty default registry with a fresh `device_id`
/// if the file does not exist yet or cannot be parsed.
pub fn load_registry(path: &Path) -> PersistedRegistry {
    match std::fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str::<PersistedRegistry>(&raw) {
            Ok(mut reg) => {
                reg.version = REGISTRY_VERSION;
                if reg.device_id.trim().is_empty() {
                    reg.device_id = generate_device_id();
                }
                reg
            }
            Err(err) => {
                tracing::warn!(
                    target: "client_runtime::persistence",
                    path = %path.display(),
                    %err,
                    "failed to parse servers.json; starting with clean registry"
                );
                PersistedRegistry {
                    version: REGISTRY_VERSION,
                    device_id: generate_device_id(),
                    servers: Vec::new(),
                }
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => PersistedRegistry {
            version: REGISTRY_VERSION,
            device_id: generate_device_id(),
            servers: Vec::new(),
        },
        Err(err) => {
            tracing::warn!(
                target: "client_runtime::persistence",
                path = %path.display(),
                %err,
                "failed to read servers.json; starting with clean registry"
            );
            PersistedRegistry {
                version: REGISTRY_VERSION,
                device_id: generate_device_id(),
                servers: Vec::new(),
            }
        }
    }
}

/// Atomically persists `registry` to `path` via temp-file write and rename.
pub fn save_registry(path: &Path, registry: &PersistedRegistry) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(registry)
        .map_err(|err| format!("serialize servers registry: {err}"))?;
    write_bytes_atomic(path, &bytes)
}

/// Loads `settings.json` from `path`, returning sanitized defaults if missing or corrupt.
pub fn load_settings(path: &Path) -> ClientSettings {
    let mut settings = match std::fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str::<PersistedSettings>(&raw) {
            Ok(envelope) => envelope.settings,
            Err(err) => {
                tracing::warn!(
                    target: "client_runtime::persistence",
                    path = %path.display(),
                    %err,
                    "failed to parse settings.json; starting with defaults"
                );
                ClientSettings::default()
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => ClientSettings::default(),
        Err(err) => {
            tracing::warn!(
                target: "client_runtime::persistence",
                path = %path.display(),
                %err,
                "failed to read settings.json; starting with defaults"
            );
            ClientSettings::default()
        }
    };
    settings.sanitize();
    settings
}

/// Atomically persists `settings` wrapped in [`PersistedSettings`] to `path`.
pub fn save_settings(path: &Path, settings: &ClientSettings) -> Result<(), String> {
    let mut clean = settings.clone();
    clean.sanitize();
    let envelope = PersistedSettings {
        version: SETTINGS_VERSION,
        settings: clean,
    };
    let bytes = serde_json::to_vec_pretty(&envelope)
        .map_err(|err| format!("serialize client settings: {err}"))?;
    write_bytes_atomic(path, &bytes)
}

struct SettingsStoreState {
    latest: ClientSettings,
    latest_gen: u64,
    persisted_gen: u64,
}

/// Single-writer, coalescing settings store backing non-blocking UI updates and shutdown flushes.
pub(crate) struct SettingsStore {
    path: Option<PathBuf>,
    state: StdMutex<SettingsStoreState>,
    write_lock: StdMutex<()>,
    notify: Arc<Notify>,
}

impl SettingsStore {
    /// Loads persisted settings synchronously at runtime startup.
    pub fn load(path: Option<PathBuf>) -> Arc<Self> {
        let initial = path.as_deref().map(load_settings).unwrap_or_default();
        Arc::new(Self {
            path,
            state: StdMutex::new(SettingsStoreState {
                latest: initial,
                latest_gen: 0,
                persisted_gen: 0,
            }),
            write_lock: StdMutex::new(()),
            notify: Arc::new(Notify::new()),
        })
    }

    /// Returns a clone of the most recent in-memory settings snapshot.
    pub fn snapshot(&self) -> ClientSettings {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest
            .clone()
    }

    /// Records updated settings and wakes the background single-flight writer without blocking.
    pub fn update(&self, mut settings: ClientSettings) {
        settings.sanitize();
        let should_notify = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.latest == settings {
                false
            } else {
                st.latest = settings;
                st.latest_gen = st.latest_gen.wrapping_add(1);
                true
            }
        };
        if should_notify {
            self.notify.notify_one();
        }
    }

    /// Spawns the coalescing background writer that flushes dirty settings on Tokio's blocking pool.
    pub fn spawn_writer(self: &Arc<Self>, tokio: &TokioHandle) {
        if self.path.is_none() {
            return;
        }
        let weak = Arc::downgrade(self);
        tokio.spawn(async move {
            while let Some(store) = weak.upgrade() {
                if store.is_dirty() {
                    let store_blocking = Arc::clone(&store);
                    let _ = tokio::task::spawn_blocking(move || {
                        store_blocking.flush();
                    })
                    .await;
                    continue;
                }
                let notified = Arc::clone(&store.notify).notified_owned();
                // Re-check dirty state after registering the waiter to avoid missed wakeups.
                if store.is_dirty() {
                    continue;
                }
                drop(store);
                notified.await;
            }
        });
    }

    /// Synchronously persists any dirty settings to disk before application shutdown.
    pub fn flush(&self) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let (gen_to_write, snapshot) = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.persisted_gen == st.latest_gen {
                    return;
                }
                (st.latest_gen, st.latest.clone())
            };

            if let Err(err) = save_settings(path, &snapshot) {
                tracing::warn!(
                    target: "client_runtime::persistence",
                    path = %path.display(),
                    %err,
                    "failed to persist settings.json"
                );
                return;
            }

            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.persisted_gen = gen_to_write;
            if st.persisted_gen == st.latest_gen {
                return;
            }
        }
    }

    fn is_dirty(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.persisted_gen != st.latest_gen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_core::model::{CloseWindowBehavior, LocalUserAudio, SnowflakeId, ThemePreference};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn registry_persists_and_reloads_atomically() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("zephyrvox-rt-persist-{nanos}"));
        let path = root.join("servers.json");

        let initial = load_registry(&path);
        assert!(initial.device_id.starts_with("dev-"));
        assert!(initial.servers.is_empty());

        let mut updated = initial.clone();
        updated.servers.push(PersistedServerEntry {
            id: generate_server_id(),
            display_name: Some("Lab Server".into()),
            card: ServerCard::parse("zephyrvox://127.0.0.1:8745?v=1").expect("parse card"),
            activity_privacy: ActivityPrivacy::Private,
        });
        save_registry(&path, &updated).expect("save registry");

        let reloaded = load_registry(&path);
        assert_eq!(reloaded, updated);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_store_persists_flushes_and_reloads_cleanly() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("zephyrvox-rt-settings-{nanos}"));
        let path = root.join("settings.json");

        let store = SettingsStore::load(Some(path.clone()));
        let mut settings = store.snapshot();
        settings.theme = ThemePreference::Light;
        settings.locale = Some("zh-CN".into());
        settings.close_window_behavior = CloseWindowBehavior::Quit;
        settings.audio.ptt_hotkey = "F14".into();
        settings.audio.output_volume = 75.0;
        settings.set_user_audio(
            "srv-1",
            SnowflakeId::new(100),
            LocalUserAudio {
                mic_volume: 140.0,
                desktop_volume: 50.0,
                mic_muted: false,
                desktop_muted: false,
            },
        );
        store.update(settings.clone());
        store.flush();

        let reloaded = SettingsStore::load(Some(path)).snapshot();
        assert_eq!(reloaded, settings);
        let _ = std::fs::remove_dir_all(&root);
    }
}
