//! Non-blocking UI-layer avatar image cache mapping `(server_id, filename)` to GPUI [`ImageSource`].

use client_core::model::{AvatarAsset, AvatarImageFormat, is_valid_avatar_filename};
use gpui_kit::{Image, ImageFormat, ImageSource};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Minimum cooldown before retrying an avatar fetch that previously failed.
const AVATAR_RETRY_COOLDOWN: Duration = Duration::from_secs(30);

type AvatarKey = (String, String);

enum AvatarEntry {
    Loading,
    Ready(ImageSource),
    Failed(Instant),
}

/// ViewModel cache storing resolved [`ImageSource`] handles for user avatars per server.
#[derive(Default)]
pub(super) struct AvatarStore {
    entries: HashMap<AvatarKey, AvatarEntry>,
}

impl AvatarStore {
    /// Returns the resolved [`ImageSource`] for `(server_id, filename)` without side effects.
    pub fn get(&self, server_id: &str, filename: &str) -> Option<ImageSource> {
        let key = (server_id.to_owned(), filename.to_owned());
        match self.entries.get(&key) {
            Some(AvatarEntry::Ready(source)) => Some(source.clone()),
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
            Some(AvatarEntry::Loading | AvatarEntry::Ready(_)) => return false,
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
            self.entries.insert(key, AvatarEntry::Ready(source));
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
