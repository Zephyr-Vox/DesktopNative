//! Atomic persistence of saved community server profiles and stable client `device_id`.

use client_core::model::{ActivityPrivacy, ServerCard};
use serde::{Deserialize, Serialize};
use std::path::Path;
use zephyrvox_sdk::transport::http::generate_idempotency_key;

/// Current on-disk JSON schema version for `servers.json`.
const REGISTRY_VERSION: u32 = 1;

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
    #[serde(default = "default_version")]
    pub version: u32,
    /// Stable per-installation device identifier for multi-device login and voice authority.
    pub device_id: String,
    /// Ordered list of saved community servers.
    #[serde(default)]
    pub servers: Vec<PersistedServerEntry>,
}

const fn default_version() -> u32 {
    REGISTRY_VERSION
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
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("create directory {}: {err}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(registry)
        .map_err(|err| format!("serialize servers registry: {err}"))?;
    let tmp_path = path.with_extension("json.tmp");
    std::fs::write(&tmp_path, bytes)
        .map_err(|err| format!("write {}: {err}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("rename {} -> {}: {err}", tmp_path.display(), path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
