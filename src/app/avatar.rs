//! Non-blocking UI-layer avatar image cache mapping `(server_id, filename)` to GPUI [`ImageSource`]
//! with bounded LRU eviction to keep runtime memory predictable across large or multi-server workspaces.

use client_core::model::{AvatarAsset, AvatarImageFormat, is_valid_avatar_filename};
use gpui_kit::{Image, ImageFormat, ImageSource};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Minimum cooldown before retrying an avatar fetch that previously failed.
const AVATAR_RETRY_COOLDOWN: Duration = Duration::from_secs(30);

/// Maximum number of ready avatar entries retained in memory simultaneously.
const MAX_CACHED_AVATARS: usize = 192;

type AvatarKey = (String, String);

enum AvatarEntry {
    Loading,
    Ready {
        source: ImageSource,
        last_used: Cell<u64>,
    },
    Failed(Instant),
}

/// ViewModel cache storing resolved [`ImageSource`] handles for user avatars per server.
pub(super) struct AvatarStore {
    entries: HashMap<AvatarKey, AvatarEntry>,
    clock: Cell<u64>,
    capacity: usize,
}

impl Default for AvatarStore {
    fn default() -> Self {
        Self::with_capacity(MAX_CACHED_AVATARS)
    }
}

impl AvatarStore {
    /// Creates an [`AvatarStore`] bounded to `capacity` ready avatar entries.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            clock: Cell::new(0),
            capacity: capacity.max(1),
        }
    }

    fn next_tick(&self) -> u64 {
        let next = self.clock.get().wrapping_add(1);
        self.clock.set(next);
        next
    }

    /// Returns the resolved [`ImageSource`] for `(server_id, filename)` and updates LRU recency
    /// without issuing network or disk side effects during `render()`.
    pub fn get(&self, server_id: &str, filename: &str) -> Option<ImageSource> {
        let key = (server_id.to_owned(), filename.to_owned());
        match self.entries.get(&key) {
            Some(AvatarEntry::Ready { source, last_used }) => {
                last_used.set(self.next_tick());
                Some(source.clone())
            }
            _ => None,
        }
    }

    /// Marks `(server_id, filename)` as loading and returns `true` when a runtime fetch should
    /// be dispatched; returns `false` if already ready, in flight, or within failure cooldown.
    pub fn begin_fetch(&mut self, server_id: &str, filename: &str) -> bool {
        if server_id.is_empty() || !is_valid_avatar_filename(filename) {
            return false;
        }
        let key = (server_id.to_owned(), filename.to_owned());
        match self.entries.get(&key) {
            Some(AvatarEntry::Loading) => return false,
            Some(AvatarEntry::Ready { last_used, .. }) => {
                last_used.set(self.next_tick());
                return false;
            }
            Some(AvatarEntry::Failed(at)) if at.elapsed() < AVATAR_RETRY_COOLDOWN => return false,
            _ => {}
        }
        self.entries.insert(key, AvatarEntry::Loading);
        true
    }

    /// Records the completion of a background avatar fetch and returns `true` when a new image
    /// became ready for rendering.
    pub fn finish_fetch(
        &mut self,
        server_id: &str,
        filename: &str,
        asset: Option<AvatarAsset>,
    ) -> bool {
        let key = (server_id.to_owned(), filename.to_owned());
        if let Some(source) = asset.and_then(asset_to_image_source) {
            let tick = self.next_tick();
            self.entries.insert(
                key,
                AvatarEntry::Ready {
                    source,
                    last_used: Cell::new(tick),
                },
            );
            self.evict_if_needed();
            true
        } else {
            self.entries
                .insert(key, AvatarEntry::Failed(Instant::now()));
            false
        }
    }

    /// Evicts all cached avatar entries belonging to `server_id`.
    pub fn remove_server(&mut self, server_id: &str) {
        self.entries.retain(|(sid, _), _| sid != server_id);
    }

    // Prunes expired failure tombstones and evicts least-recently-used ready entries beyond `capacity`.
    fn evict_if_needed(&mut self) {
        self.entries.retain(|_, entry| match entry {
            AvatarEntry::Failed(at) => at.elapsed() < AVATAR_RETRY_COOLDOWN,
            _ => true,
        });

        let ready_count = self
            .entries
            .values()
            .filter(|entry| matches!(entry, AvatarEntry::Ready { .. }))
            .count();
        if ready_count <= self.capacity {
            return;
        }

        let excess = ready_count - self.capacity;
        let mut victims: Vec<(u64, AvatarKey)> = self
            .entries
            .iter()
            .filter_map(|(key, entry)| match entry {
                AvatarEntry::Ready { last_used, .. } => Some((last_used.get(), key.clone())),
                _ => None,
            })
            .collect();
        victims.sort_unstable_by_key(|(tick, _)| *tick);
        for (_, key) in victims.into_iter().take(excess) {
            self.entries.remove(&key);
        }
    }
}

// Converts a runtime-resolved `AvatarAsset` into a GPUI `ImageSource`.
fn asset_to_image_source(asset: AvatarAsset) -> Option<ImageSource> {
    match asset {
        AvatarAsset::File(path) => Some(ImageSource::from(path)),
        AvatarAsset::Bytes { content_type, data } => {
            let detected = AvatarImageFormat::from_mime(&content_type)
                .or_else(|| AvatarImageFormat::detect(None, &data))?;
            let gpui_format = match detected {
                AvatarImageFormat::Png => ImageFormat::Png,
                AvatarImageFormat::Jpeg => ImageFormat::Jpeg,
                AvatarImageFormat::Webp => ImageFormat::Webp,
                AvatarImageFormat::Gif => ImageFormat::Gif,
                AvatarImageFormat::Bmp => ImageFormat::Bmp,
                AvatarImageFormat::Tiff => ImageFormat::Tiff,
            };
            Some(ImageSource::from(Arc::new(Image::from_bytes(
                gpui_format,
                data.to_vec(),
            ))))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn file_asset(name: &str) -> Option<AvatarAsset> {
        Some(AvatarAsset::File(PathBuf::from(name)))
    }

    #[test]
    fn avatar_store_evicts_least_recently_used_entries_past_capacity() {
        let mut store = AvatarStore::with_capacity(2);
        assert!(store.begin_fetch("srv-1", "1001.png"));
        assert!(store.finish_fetch("srv-1", "1001.png", file_asset("1001.png")));
        assert!(store.begin_fetch("srv-1", "1002.png"));
        assert!(store.finish_fetch("srv-1", "1002.png", file_asset("1002.png")));

        // Touch `1001.png` so `1002.png` becomes the least recently used entry.
        assert!(store.get("srv-1", "1001.png").is_some());

        assert!(store.begin_fetch("srv-1", "1003.png"));
        assert!(store.finish_fetch("srv-1", "1003.png", file_asset("1003.png")));

        assert!(store.get("srv-1", "1001.png").is_some());
        assert!(store.get("srv-1", "1003.png").is_some());
        assert!(store.get("srv-1", "1002.png").is_none());
    }
}
