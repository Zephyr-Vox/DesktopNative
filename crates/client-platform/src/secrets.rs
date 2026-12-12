//! Per-server authentication credential persistence capability.
//!
//! Ships a working, atomic, restricted-permission [`FileSecretStore`] (`0600` on Unix) so
//! `client-runtime` persists sessions immediately across restarts while allowing OS platform
//! agents to swap in native OS keychains (Windows Credential Manager, macOS Keychain, Linux
//! Secret Service) behind the same [`SecretStore`] trait.

use crate::PlatformError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Mutex;

/// Serializable session token pair stored per saved community server.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTokenPair {
    /// Short-lived bearer access token.
    pub access_token: String,
    /// Rotated long-lived refresh token.
    pub refresh_token: String,
    /// Relative access token lifetime in milliseconds (`0` falls back to `access_expires_at - server_time`).
    #[serde(default)]
    pub access_expires_in_ms: i64,
    /// Access token expiry timestamp in Unix milliseconds.
    pub access_expires_at: i64,
    /// Server clock timestamp in Unix milliseconds when the pair was issued.
    pub server_time: i64,
}

impl fmt::Debug for StoredTokenPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredTokenPair")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .field("access_expires_in_ms", &self.access_expires_in_ms)
            .field("access_expires_at", &self.access_expires_at)
            .field("server_time", &self.server_time)
            .finish()
    }
}

/// Platform capability storing per-server authentication token pairs across restarts.
///
/// Implementations must be thread-safe (`Send + Sync`) and handle missing entries as `Ok(None)`.
pub trait SecretStore: Send + Sync + 'static {
    /// Human-readable backend name for diagnostics (`"file"`, `"windows-credential-manager"`, etc.).
    fn backend_name(&self) -> &'static str;

    /// Loads the stored token pair for `server_id`, returning `Ok(None)` if not signed in.
    fn load_tokens(&self, server_id: &str) -> Result<Option<StoredTokenPair>, PlatformError>;

    /// Atomically saves or replaces the token pair for `server_id`.
    fn save_tokens(&self, server_id: &str, tokens: &StoredTokenPair) -> Result<(), PlatformError>;

    /// Removes any stored token pair for `server_id` (no-op if absent).
    fn clear_tokens(&self, server_id: &str) -> Result<(), PlatformError>;
}

/// Pure in-memory [`SecretStore`] used by unit tests and ephemeral sessions.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    entries: Mutex<BTreeMap<String, StoredTokenPair>>,
}

impl MemorySecretStore {
    /// Creates an empty in-memory secret store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MemorySecretStore {
    fn backend_name(&self) -> &'static str {
        "memory"
    }

    fn load_tokens(&self, server_id: &str) -> Result<Option<StoredTokenPair>, PlatformError> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.get(server_id).cloned())
    }

    fn save_tokens(&self, server_id: &str, tokens: &StoredTokenPair) -> Result<(), PlatformError> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(server_id.to_owned(), tokens.clone());
        Ok(())
    }

    fn clear_tokens(&self, server_id: &str) -> Result<(), PlatformError> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(server_id);
        Ok(())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CredentialFilePayload {
    version: u32,
    servers: BTreeMap<String, StoredTokenPair>,
}

/// File-backed [`SecretStore`] storing per-server token pairs in a user-private JSON file
/// (`0600` on Unix) via atomic temp-file replacement.
#[derive(Debug)]
pub struct FileSecretStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileSecretStore {
    /// Creates a new [`FileSecretStore`] persisting to `path`.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    // Reads the credential map from disk, returning an empty map if the file does not exist yet.
    fn read_unlocked(&self) -> Result<CredentialFilePayload, PlatformError> {
        match std::fs::read_to_string(&self.path) {
            Ok(raw) => serde_json::from_str(&raw).map_err(|err| {
                PlatformError::SecretStore(format!("parse {}: {err}", self.path.display()))
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(CredentialFilePayload {
                version: 1,
                servers: BTreeMap::new(),
            }),
            Err(err) => Err(PlatformError::Io(format!(
                "read {}: {err}",
                self.path.display()
            ))),
        }
    }

    // Atomically writes `payload` to a sibling temp file, tightens Unix permissions to `0600`,
    // and renames over the target path.
    fn write_unlocked(&self, payload: &CredentialFilePayload) -> Result<(), PlatformError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| PlatformError::Io(format!("create {}: {err}", parent.display())))?;
        }
        let encoded = serde_json::to_vec_pretty(payload)
            .map_err(|err| PlatformError::SecretStore(format!("serialize credentials: {err}")))?;
        let tmp_path = self.path.with_extension("json.tmp");
        std::fs::write(&tmp_path, encoded)
            .map_err(|err| PlatformError::Io(format!("write {}: {err}", tmp_path.display())))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(&tmp_path, perms).map_err(|err| {
                PlatformError::Io(format!("chmod 0600 {}: {err}", tmp_path.display()))
            })?;
        }

        std::fs::rename(&tmp_path, &self.path).map_err(|err| {
            let _ = std::fs::remove_file(&tmp_path);
            PlatformError::Io(format!(
                "rename {} -> {}: {err}",
                tmp_path.display(),
                self.path.display()
            ))
        })?;
        Ok(())
    }
}

impl SecretStore for FileSecretStore {
    fn backend_name(&self) -> &'static str {
        "file"
    }

    fn load_tokens(&self, server_id: &str) -> Result<Option<StoredTokenPair>, PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.read_unlocked()?.servers.get(server_id).cloned())
    }

    fn save_tokens(&self, server_id: &str, tokens: &StoredTokenPair) -> Result<(), PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut payload = self.read_unlocked()?;
        payload.version = 1;
        payload.servers.insert(server_id.to_owned(), tokens.clone());
        self.write_unlocked(&payload)
    }

    fn clear_tokens(&self, server_id: &str) -> Result<(), PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut payload = self.read_unlocked()?;
        if payload.servers.remove(server_id).is_some() {
            payload.version = 1;
            self.write_unlocked(&payload)?;
        }
        Ok(())
    }
}
