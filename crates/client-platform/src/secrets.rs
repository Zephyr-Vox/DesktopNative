//! Per-server authentication credential persistence capability.
//!
//! Ships a working, atomic, restricted-permission [`FileSecretStore`] (`0600` on Unix) so
//! `client-runtime` persists sessions immediately across restarts while allowing OS platform
//! agents to swap in native OS keychains (Windows Credential Manager, macOS Keychain, Linux
//! Secret Service) behind the same [`SecretStore`] trait.

use crate::{PlatformError, write_file_atomic};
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

    // Reads the credential map from disk, recovering gracefully as an empty map if the file does
    // not exist yet, is empty, or was corrupted on disk. Returns `(payload, needs_repair)`.
    fn read_unlocked(&self) -> Result<(CredentialFilePayload, bool), PlatformError> {
        let empty = || CredentialFilePayload {
            version: 1,
            servers: BTreeMap::new(),
        };
        match std::fs::read_to_string(&self.path) {
            Ok(raw) => {
                let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw).trim();
                if trimmed.is_empty() {
                    tracing::warn!(
                        target: "client_platform::secrets",
                        path = %self.path.display(),
                        "credentials file is empty; treating as signed out and scheduling repair"
                    );
                    return Ok((empty(), true));
                }
                match serde_json::from_str::<CredentialFilePayload>(trimmed) {
                    Ok(payload) => Ok((payload, false)),
                    Err(err) => {
                        tracing::warn!(
                            target: "client_platform::secrets",
                            path = %self.path.display(),
                            %err,
                            "credentials file is corrupt; resetting stored sessions"
                        );
                        Ok((empty(), true))
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok((empty(), false)),
            Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                tracing::warn!(
                    target: "client_platform::secrets",
                    path = %self.path.display(),
                    %err,
                    "credentials file contains invalid UTF-8; resetting stored sessions"
                );
                Ok((empty(), true))
            }
            Err(err) => Err(PlatformError::Io(format!(
                "read {}: {err}",
                self.path.display()
            ))),
        }
    }

    // Atomically writes `payload` with `0600` permissions on Unix and durable disk flush.
    fn write_unlocked(&self, payload: &CredentialFilePayload) -> Result<(), PlatformError> {
        let encoded = serde_json::to_vec_pretty(payload)
            .map_err(|err| PlatformError::SecretStore(format!("serialize credentials: {err}")))?;
        write_file_atomic(&self.path, &encoded, true)
    }
}

impl SecretStore for FileSecretStore {
    fn backend_name(&self) -> &'static str {
        "file"
    }

    fn load_tokens(&self, server_id: &str) -> Result<Option<StoredTokenPair>, PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (payload, needs_repair) = self.read_unlocked()?;
        if needs_repair {
            let _ = self.write_unlocked(&payload);
        }
        Ok(payload.servers.get(server_id).cloned())
    }

    fn save_tokens(&self, server_id: &str, tokens: &StoredTokenPair) -> Result<(), PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut payload, _) = self.read_unlocked()?;
        payload.version = 1;
        payload.servers.insert(server_id.to_owned(), tokens.clone());
        self.write_unlocked(&payload)
    }

    fn clear_tokens(&self, server_id: &str) -> Result<(), PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut payload, needs_repair) = self.read_unlocked()?;
        if payload.servers.remove(server_id).is_some() || needs_repair {
            payload.version = 1;
            self.write_unlocked(&payload)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_credentials_path(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!("zv-secrets-test-{label}-{nonce}"))
            .join("credentials.json")
    }

    fn sample_pair() -> StoredTokenPair {
        StoredTokenPair {
            access_token: "access-123".to_owned(),
            refresh_token: "refresh-456".to_owned(),
            access_expires_in_ms: 900_000,
            access_expires_at: 2_000_000,
            server_time: 1_100_000,
        }
    }

    #[test]
    fn file_secret_store_recovers_from_empty_or_corrupt_json_file() {
        let path = temp_credentials_path("corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();

        let store = FileSecretStore::new(path.clone());
        assert_eq!(store.load_tokens("srv-1").unwrap(), None);

        // Saving after an empty/corrupt file must succeed and repair disk state.
        std::fs::write(&path, "{truncated").unwrap();
        let pair = sample_pair();
        store.save_tokens("srv-1", &pair).unwrap();
        assert_eq!(store.load_tokens("srv-1").unwrap(), Some(pair));

        // Clearing when corrupt must also repair without error.
        std::fs::write(&path, "   ").unwrap();
        store.clear_tokens("srv-1").unwrap();
        assert_eq!(store.load_tokens("srv-1").unwrap(), None);
        let repaired = std::fs::read_to_string(&path).unwrap();
        assert!(serde_json::from_str::<CredentialFilePayload>(&repaired).is_ok());

        // Invalid UTF-8 bytes must also recover cleanly without blocking sign-in.
        std::fs::write(&path, [0xff_u8, 0xfe, 0x00, 0x01]).unwrap();
        assert_eq!(store.load_tokens("srv-1").unwrap(), None);
        let repaired = std::fs::read_to_string(&path).unwrap();
        assert!(serde_json::from_str::<CredentialFilePayload>(&repaired).is_ok());

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn file_secret_store_accepts_utf8_bom_prefixed_json() {
        let path = temp_credentials_path("bom");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let pair = sample_pair();
        let mut servers = BTreeMap::new();
        servers.insert("srv-bom".to_owned(), pair.clone());
        let json = serde_json::to_string(&CredentialFilePayload {
            version: 1,
            servers,
        })
        .unwrap();
        std::fs::write(&path, format!("\u{feff}{json}")).unwrap();

        let store = FileSecretStore::new(path.clone());
        assert_eq!(store.load_tokens("srv-bom").unwrap(), Some(pair));

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
