//! Disk-backed, singleflight-deduplicated media cache for user avatars and server icons.

use crate::convert::http_error_to_app_error;
use crate::persistence::write_bytes_atomic;
use client_core::model::{AppError, AvatarAsset, is_valid_media_ref};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::watch;
use zephyrvox_sdk as sdk;

type CacheKey = (String, String);
type InFlightResult = Option<Result<AvatarAsset, AppError>>;

/// Immutable on-disk media cache with in-flight request coalescing.
///
/// Handles both server-relative media object names (`/api/v2/media/:file`) and external
/// `https://...` media URLs (such as ZephyrPass CDN avatars) via `ApiClient::fetch_media`.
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

    /// Resolves `(server_id, media_ref)` from disk cache or downloads it via `client.api().fetch_media`,
    /// deduplicating concurrent callers for the same media reference.
    pub async fn fetch(
        self: &Arc<Self>,
        server_id: &str,
        media_ref: &str,
        media_base_url: &str,
        client: &sdk::Client,
    ) -> Result<AvatarAsset, AppError> {
        let trimmed = media_ref.trim();
        if !is_valid_media_ref(trimmed) {
            return Err(AppError::InvalidInput);
        }

        let cache_path = self.cache_path(server_id, trimmed);

        // Fast path: check immutable disk cache on Tokio's blocking pool.
        if let Some(path) = cache_path.clone() {
            let exists = tokio::task::spawn_blocking(move || is_non_empty_file(&path))
                .await
                .unwrap_or(false);
            if exists {
                return Ok(AvatarAsset::File(cache_path.expect("checked Some")));
            }
        }

        // Singleflight coalescing: wait on an active download for the same `(server_id, media_ref)`.
        let key = (server_id.to_owned(), trimmed.to_owned());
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
                    return Err(AppError::Internal("media fetch task cancelled".into()));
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
            .fetch_media(media_base_url, trimmed)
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
                                "failed to write media cache file; serving bytes from memory"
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
                                "blocking media cache write task failed; serving bytes from memory"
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

    /// Removes all cached media files belonging to `server_id` (best-effort on server removal).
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

    fn cache_path(&self, server_id: &str, media_ref: &str) -> Option<PathBuf> {
        let filename = cache_filename_for_media_ref(media_ref);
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

fn is_non_empty_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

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

/// Maps any valid media reference (bare filename or external `http(s)://` URL) to a deterministic
/// single-component filename safe across Windows, macOS, and Linux filesystems.
fn cache_filename_for_media_ref(media_ref: &str) -> String {
    if !media_ref.starts_with("http://") && !media_ref.starts_with("https://") {
        return media_ref.to_owned();
    }
    let digest = fnv1a_128_hex(media_ref.as_bytes());
    let ext = extract_safe_url_extension(media_ref).unwrap_or("img");
    format!("ext-{digest}.{ext}")
}

fn extract_safe_url_extension(url: &str) -> Option<&str> {
    let path_only = url.split(['?', '#']).next()?;
    let last_segment = path_only.rsplit('/').next()?;
    let (_, ext) = last_segment.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        "webp" => Some("webp"),
        "gif" => Some("gif"),
        "bmp" => Some("bmp"),
        _ => None,
    }
}

fn fnv1a_128_hex(bytes: &[u8]) -> String {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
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

    #[test]
    fn cache_filename_preserves_bare_objects_and_hashes_external_urls() {
        assert_eq!(
            cache_filename_for_media_ref("731928371.jpg"),
            "731928371.jpg"
        );
        let ext_a = cache_filename_for_media_ref("https://cdn.zephyrvox.top/avatars/123.webp?v=1");
        let ext_b = cache_filename_for_media_ref("https://cdn.zephyrvox.top/avatars/123.webp?v=2");
        assert!(ext_a.starts_with("ext-"));
        assert!(ext_a.ends_with(".webp"));
        assert!(!ext_a.contains('/') && !ext_a.contains(':'));
        assert_ne!(ext_a, ext_b);
    }
}
