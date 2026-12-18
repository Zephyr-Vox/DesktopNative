//! Adapter bridging `client_platform::SecretStore` to `zephyrvox_sdk::CredentialStore`.

use client_platform::{SecretStore, StoredTokenPair};
use std::sync::Arc;
use zephyrvox_sdk::{CredentialStore, CredentialStoreError, TokenPair, transport::http::BoxFuture};

/// Per-server [`CredentialStore`] backed by a shared platform [`SecretStore`].
#[derive(Clone)]
pub struct PlatformCredentialStore {
    server_id: String,
    store: Arc<dyn SecretStore>,
}

impl PlatformCredentialStore {
    /// Creates a credential store adapter scoped to `server_id`.
    pub fn new(server_id: impl Into<String>, store: Arc<dyn SecretStore>) -> Self {
        Self {
            server_id: server_id.into(),
            store,
        }
    }
}

impl CredentialStore for PlatformCredentialStore {
    fn load(&self) -> BoxFuture<'_, Result<Option<TokenPair>, CredentialStoreError>> {
        Box::pin(async move {
            let loaded = self
                .store
                .load_tokens(&self.server_id)
                .map_err(|err| CredentialStoreError::Storage(err.to_string()))?;
            let Some(stored) = loaded else {
                return Ok(None);
            };
            // Preserve stored relative lifetime if present; otherwise derive safely from timestamps.
            let expires_in_ms = if stored.access_expires_in_ms > 0 {
                stored.access_expires_in_ms
            } else {
                stored
                    .access_expires_at
                    .saturating_sub(stored.server_time)
                    .max(1)
            };
            match TokenPair::from_wire(
                stored.access_token,
                stored.refresh_token,
                expires_in_ms,
                stored.access_expires_at,
                stored.server_time,
            ) {
                Ok(pair) => Ok(Some(pair)),
                Err(err) => {
                    tracing::warn!(
                        target: "client_runtime::credentials",
                        server_id = %self.server_id,
                        %err,
                        "discarding corrupt stored token pair"
                    );
                    let _ = self.store.clear_tokens(&self.server_id);
                    Ok(None)
                }
            }
        })
    }

    fn save(&self, tokens: &TokenPair) -> BoxFuture<'_, Result<(), CredentialStoreError>> {
        let expires_in_ms = i64::try_from(tokens.access_expires_in().as_millis())
            .unwrap_or(i64::MAX)
            .max(1);
        let stored = StoredTokenPair {
            access_token: tokens.access_token().as_str().to_owned(),
            refresh_token: tokens.refresh_token().as_str().to_owned(),
            access_expires_in_ms: expires_in_ms,
            access_expires_at: tokens.access_expires_at(),
            server_time: tokens.server_time(),
        };
        Box::pin(async move {
            self.store
                .save_tokens(&self.server_id, &stored)
                .map_err(|err| CredentialStoreError::Storage(err.to_string()))
        })
    }

    fn clear(&self) -> BoxFuture<'_, Result<(), CredentialStoreError>> {
        Box::pin(async move {
            self.store
                .clear_tokens(&self.server_id)
                .map_err(|err| CredentialStoreError::Storage(err.to_string()))
        })
    }
}
