//! Disk-backed, singleflight-deduplicated avatar cache fetched over SPKI-pinned SDK transports.

use crate::convert::http_error_to_app_error;
use crate::persistence::write_bytes_atomic;
use client_core::model::{AppError, AvatarAsset, is_valid_avatar_filename};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::watch;
use zephyrvox_sdk as sdk;

type CacheKey = (String, String);
type InFlightResult = Option<Result<AvatarAsset, AppError>>;

/// Immutable on-disk avatar cache with in-flight request coalescing.
///
/// CommunityServer generates a fresh unique Snowflake filename on every avatar upload, so cached
/// `(server_id, filename)` objects are immutable and never need TTL revalidation.
pub(crate) struct AvatarCache {
    root_dir: Option<PathBuf>,
    in_flight: StdMutex<HashMap<CacheKey, watch::Receiver<InFlightResult>>>,
}

impl AvatarCache {
    /// Creates a new [`AvatarCache`] storing downloaded objects under `root_dir` when available.
    pub fn new(root_dir: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            root_dir,
            in_flight: StdMutex::new(HashMap::new()),
        })
    }

    /// Resolves `(server_id, filename)` from disk cache or downloads it via `client`'s SPKI-pinned
    /// HTTP transport, deduplicating concurrent callers for the same avatar.
    pub async fn fetch(
        self: &Arc<Self>,
        server_id: &str,
        filename: &str,
        avatar_base_path: &str,
        client: &sdk::Client,
    ) -> Result<AvatarAsset, AppError> {
        if !is_valid_avatar_filename(filename) {
            return Err(AppError::InvalidInput);
        }

        let cache_path = self.cache_path(server_id, filename);

        // Fast path: check immutable disk cache on Tokio's blocking pool.
        if let Some(path) = cache_path.clone() {
            let exists = tokio::task::spawn_blocking(move || is_non_empty_file(&path))
                .await
                .unwrap_or(false);
            if exists {
                return Ok(AvatarAsset::File(cache_path.expect("checked Some")));
            }
        }

        // Singleflight coalescing: wait on an active download for the same `(server_id, filename)`.
        let key = (server_id.to_owned(), filename.to_owned());
        let (tx_owner, mut rx_waiter) = {
            let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing_rx) = map.get(&key) {
                (None, Some(existing_rx.clone()))
            } else {
                let (tx, rx) = watch::channel(None);
                map.insert(key.clone(), rx);
                (Some(tx), None)
            }
        };

        if let Some(ref mut rx) = rx_waiter {
            loop {
                if let Some(result) = rx.borrow().clone() {
                    return result;
                }
                if rx.changed().await.is_err() {
                    return Err(AppError::Internal("avatar fetch task cancelled".into()));
                }
            }
        }

        let tx = tx_owner.expect("leader always owns sender");
        let _cleanup = InFlightGuard {
            cache: Arc::clone(self),
            key: key.clone(),
        };

        let fetched = client
            .api()
            .users()
            .fetch_avatar(avatar_base_path, filename)
            .await
            .map_err(|err| http_error_to_app_error(&err));

        let result = match fetched {
            Ok(payload) => {
                if payload.bytes.is_empty() {
                    Err(AppError::NotFound)
                } else if let Some(path) = cache_path {
                    let bytes = payload.bytes.clone();
                    let path_for_write = path.clone();
                    let write_res = tokio::task::spawn_blocking(move || {
                        write_bytes_atomic(&path_for_write, &bytes)
                    })
                    .await;
                    match write_res {
                        Ok(Ok(())) => Ok(AvatarAsset::File(path)),
                        Ok(Err(err)) => {
                            tracing::warn!(
                                target: "client_runtime::avatar_cache",
                                %err,
                                "failed to write avatar cache file; serving bytes from memory"
                            );
                            Ok(AvatarAsset::Bytes {
                                content_type: payload.content_type,
                                data: Arc::from(payload.bytes.to_vec()),
                            })
                        }
                        Err(err) => {
                            tracing::warn!(
                                target: "client_runtime::avatar_cache",
                                %err,
                                "blocking avatar cache write task failed; serving bytes from memory"
                            );
                            Ok(AvatarAsset::Bytes {
                                content_type: payload.content_type,
                                data: Arc::from(payload.bytes.to_vec()),
                            })
                        }
                    }
                } else {
                    Ok(AvatarAsset::Bytes {
                        content_type: payload.content_type,
                        data: Arc::from(payload.bytes.to_vec()),
                    })
                }
            }
            Err(err) => Err(err),
        };

        let _ = tx.send(Some(result.clone()));
        result
    }

    /// Removes all cached avatar files belonging to `server_id` (best-effort on server removal).
    pub fn remove_server(&self, server_id: &str) {
        let Some(dir) = self.server_dir(server_id) else {
            return;
        };
        let _ = std::fs::remove_dir_all(dir);
    }

    fn server_dir(&self, server_id: &str) -> Option<PathBuf> {
        let root = self.root_dir.as_ref()?;
        let safe_id = sanitize_server_dir_name(server_id);
        Some(root.join(safe_id))
    }

    fn cache_path(&self, server_id: &str, filename: &str) -> Option<PathBuf> {
        Some(self.server_dir(server_id)?.join(filename))
    }
}

struct InFlightGuard {
    cache: Arc<AvatarCache>,
    key: CacheKey,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.cache
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

// Checks whether `path` exists as a regular non-empty file.
fn is_non_empty_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

// Sanitizes a local server profile ID into a safe single directory component.
fn sanitize_server_dir_name(server_id: &str) -> String {
    let cleaned: String = server_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    if cleaned.is_empty() {
        "default".to_owned()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_server_dir_strips_traversal_characters() {
        assert_eq!(sanitize_server_dir_name("srv-abc123"), "srv-abc123");
        assert_eq!(sanitize_server_dir_name("../etc/passwd"), "etcpasswd");
        assert_eq!(sanitize_server_dir_name("///"), "default");
    }
}
