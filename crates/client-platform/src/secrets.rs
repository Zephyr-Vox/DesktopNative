//! Per-server and ZephyrPass authentication credential persistence capability.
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

const CREDENTIAL_FILE_VERSION: u32 = 2;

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

/// Serializable ZephyrPass OAuth 2.0 session stored per normalized issuer URL.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredZephyrPassSession {
    /// Canonical normalized ZephyrPass issuer URL (no trailing slash).
    pub issuer: String,
    /// OAuth 2.0 `client_id` used to mint tokens.
    pub client_id: String,
    /// Short-lived OAuth access token (`at+jwt`).
    pub access_token: String,
    /// Optional rotatable OAuth refresh token (present when `offline_access` was granted).
    pub refresh_token: Option<String>,
    /// Access token expiry timestamp in Unix milliseconds.
    pub expires_at_ms: i64,
    /// Space-split granted scopes.
    pub scopes: Vec<String>,
    /// ZephyrPass user ID (`sub`).
    pub user_id: String,
    /// ZephyrPass username.
    pub username: String,
    /// ZephyrPass display nickname.
    pub nickname: String,
    /// Optional absolute public avatar URL.
    pub avatar_url: Option<String>,
    /// Optional email address when `email` scope was granted.
    pub email: Option<String>,
    /// Monotonic ZephyrPass profile revision counter (`0` when unknown).
    #[serde(default)]
    pub profile_version: i64,
    /// Optional 64-char lowercase SHA-256 hex digest of the ZephyrPass avatar image.
    #[serde(default)]
    pub avatar_hash: Option<String>,
}

impl fmt::Debug for StoredZephyrPassSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredZephyrPassSession")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at_ms", &self.expires_at_ms)
            .field("scopes", &self.scopes)
            .field("user_id", &self.user_id)
            .field("username", &self.username)
            .field("profile_version", &self.profile_version)
            .field("avatar_hash", &self.avatar_hash)
            .finish()
    }
}

/// Platform capability storing per-server and ZephyrPass authentication sessions across restarts.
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

    /// Loads all stored ZephyrPass OAuth sessions keyed by issuer.
    fn load_zephyrpass_sessions(&self) -> Result<Vec<StoredZephyrPassSession>, PlatformError>;

    /// Atomically saves or replaces a ZephyrPass OAuth session keyed by `session.issuer`.
    fn save_zephyrpass_session(
        &self,
        session: &StoredZephyrPassSession,
    ) -> Result<(), PlatformError>;

    /// Removes any stored ZephyrPass OAuth session for `issuer` (no-op if absent).
    fn clear_zephyrpass_session(&self, issuer: &str) -> Result<(), PlatformError>;
}

#[derive(Debug, Default)]
struct MemorySecretEntries {
    servers: BTreeMap<String, StoredTokenPair>,
    zephyrpass: BTreeMap<String, StoredZephyrPassSession>,
}

/// Pure in-memory [`SecretStore`] used by unit tests and ephemeral sessions.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    entries: Mutex<MemorySecretEntries>,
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
        Ok(guard.servers.get(server_id).cloned())
    }

    fn save_tokens(&self, server_id: &str, tokens: &StoredTokenPair) -> Result<(), PlatformError> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.servers.insert(server_id.to_owned(), tokens.clone());
        Ok(())
    }

    fn clear_tokens(&self, server_id: &str) -> Result<(), PlatformError> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.servers.remove(server_id);
        Ok(())
    }

    fn load_zephyrpass_sessions(&self) -> Result<Vec<StoredZephyrPassSession>, PlatformError> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.zephyrpass.values().cloned().collect())
    }

    fn save_zephyrpass_session(
        &self,
        session: &StoredZephyrPassSession,
    ) -> Result<(), PlatformError> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .zephyrpass
            .insert(session.issuer.clone(), session.clone());
        Ok(())
    }

    fn clear_zephyrpass_session(&self, issuer: &str) -> Result<(), PlatformError> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.zephyrpass.remove(issuer);
        Ok(())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CredentialFilePayload {
    version: u32,
    #[serde(default)]
    servers: BTreeMap<String, StoredTokenPair>,
    #[serde(default)]
    zephyrpass: BTreeMap<String, StoredZephyrPassSession>,
}

/// File-backed [`SecretStore`] storing per-server token pairs and ZephyrPass sessions in a
/// user-private JSON file (`0600` on Unix) via atomic temp-file replacement.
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
    // not exist yet, is empty, uses an incompatible schema version, or was corrupted on disk.
    fn read_unlocked(&self) -> Result<(CredentialFilePayload, bool), PlatformError> {
        let empty = || CredentialFilePayload {
            version: CREDENTIAL_FILE_VERSION,
            servers: BTreeMap::new(),
            zephyrpass: BTreeMap::new(),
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
                    Ok(payload) if payload.version == CREDENTIAL_FILE_VERSION => {
                        Ok((payload, false))
                    }
                    Ok(payload) => {
                        tracing::info!(
                            target: "client_platform::secrets",
                            path = %self.path.display(),
                            found_version = payload.version,
                            expected_version = CREDENTIAL_FILE_VERSION,
                            "credentials schema version changed; resetting stored sessions"
                        );
                        Ok((empty(), true))
                    }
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
        payload.version = CREDENTIAL_FILE_VERSION;
        payload.servers.insert(server_id.to_owned(), tokens.clone());
        self.write_unlocked(&payload)
    }

    fn clear_tokens(&self, server_id: &str) -> Result<(), PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut payload, needs_repair) = self.read_unlocked()?;
        if payload.servers.remove(server_id).is_some() || needs_repair {
            payload.version = CREDENTIAL_FILE_VERSION;
            self.write_unlocked(&payload)?;
        }
        Ok(())
    }

    fn load_zephyrpass_sessions(&self) -> Result<Vec<StoredZephyrPassSession>, PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (payload, needs_repair) = self.read_unlocked()?;
        if needs_repair {
            let _ = self.write_unlocked(&payload);
        }
        Ok(payload.zephyrpass.values().cloned().collect())
    }

    fn save_zephyrpass_session(
        &self,
        session: &StoredZephyrPassSession,
    ) -> Result<(), PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut payload, _) = self.read_unlocked()?;
        payload.version = CREDENTIAL_FILE_VERSION;
        payload
            .zephyrpass
            .insert(session.issuer.clone(), session.clone());
        self.write_unlocked(&payload)
    }

    fn clear_zephyrpass_session(&self, issuer: &str) -> Result<(), PlatformError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut payload, needs_repair) = self.read_unlocked()?;
        if payload.zephyrpass.remove(issuer).is_some() || needs_repair {
            payload.version = CREDENTIAL_FILE_VERSION;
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

    fn sample_zp_session() -> StoredZephyrPassSession {
        StoredZephyrPassSession {
            issuer: "https://pass.zephyrvox.top".to_owned(),
            client_id: "zephyrvox-desktop".to_owned(),
            access_token: "zp-access-secret".to_owned(),
            refresh_token: Some("zp-refresh-secret".to_owned()),
            expires_at_ms: 9_000_000,
            scopes: vec!["openid".into(), "profile".into(), "services".into()],
            user_id: "usr_123".to_owned(),
            username: "alice".to_owned(),
            nickname: "Alice".to_owned(),
            avatar_url: Some("https://cdn.zephyrvox.top/avatars/alice.webp".to_owned()),
            email: None,
            profile_version: 1,
            avatar_hash: Some("0123456789abcdef".to_owned()),
        }
    }

    #[test]
    fn file_secret_store_recovers_from_empty_or_corrupt_json_file() {
        let path = temp_credentials_path("corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();

        let store = FileSecretStore::new(path.clone());
        assert_eq!(store.load_tokens("srv-1").unwrap(), None);

        std::fs::write(&path, "{truncated").unwrap();
        let pair = sample_pair();
        store.save_tokens("srv-1", &pair).unwrap();
        assert_eq!(store.load_tokens("srv-1").unwrap(), Some(pair));

        std::fs::write(&path, "   ").unwrap();
        store.clear_tokens("srv-1").unwrap();
        assert_eq!(store.load_tokens("srv-1").unwrap(), None);
        let repaired = std::fs::read_to_string(&path).unwrap();
        assert!(serde_json::from_str::<CredentialFilePayload>(&repaired).is_ok());

        std::fs::write(&path, [0xff_u8, 0xfe, 0x00, 0x01]).unwrap();
        assert_eq!(store.load_tokens("srv-1").unwrap(), None);
        let repaired = std::fs::read_to_string(&path).unwrap();
        assert!(serde_json::from_str::<CredentialFilePayload>(&repaired).is_ok());

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn file_secret_store_round_trips_zephyrpass_sessions_and_redacts_debug() {
        let path = temp_credentials_path("zp");
        let store = FileSecretStore::new(path.clone());
        let session = sample_zp_session();
        let dbg = format!("{session:?}");
        assert!(!dbg.contains("zp-access-secret"));
        assert!(!dbg.contains("zp-refresh-secret"));

        assert!(store.load_zephyrpass_sessions().unwrap().is_empty());
        store.save_zephyrpass_session(&session).unwrap();
        assert_eq!(
            store.load_zephyrpass_sessions().unwrap(),
            vec![session.clone()]
        );

        store.clear_zephyrpass_session(&session.issuer).unwrap();
        assert!(store.load_zephyrpass_sessions().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn file_secret_store_accepts_utf8_bom_prefixed_v2_json() {
        let path = temp_credentials_path("bom");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let pair = sample_pair();
        let mut servers = BTreeMap::new();
        servers.insert("srv-bom".to_owned(), pair.clone());
        let json = serde_json::to_string(&CredentialFilePayload {
            version: CREDENTIAL_FILE_VERSION,
            servers,
            zephyrpass: BTreeMap::new(),
        })
        .unwrap();
        std::fs::write(&path, format!("\u{feff}{json}")).unwrap();

        let store = FileSecretStore::new(path.clone());
        assert_eq!(store.load_tokens("srv-bom").unwrap(), Some(pair));

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
