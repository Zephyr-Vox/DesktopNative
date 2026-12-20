//! Pure media upload validation, MIME detection, reference sanitization, and asset types.

use crate::model::AppError;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Default public URL base path for server-hosted media objects (user avatars & server icons).
pub const DEFAULT_MEDIA_BASE_URL: &str = "/api/v2/media";

/// Synthetic cache scope passed to `ClientRuntime::fetch_media` for server-independent external
/// media URLs (such as desktop ZephyrPass user avatars).
pub const GLOBAL_MEDIA_SCOPE: &str = "_global";

/// Client-side upper bound on avatar and server icon uploads (`10 MiB`), matching `CommunityServer`.
pub const MAX_AVATAR_UPLOAD_BYTES: usize = 10 * 1024 * 1024;

/// Supported raster image formats accepted by `CommunityServer`'s media transcoder and UI cropper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarImageFormat {
    /// Portable Network Graphics (`image/png`).
    Png,
    /// JPEG (`image/jpeg`).
    Jpeg,
    /// WebP (`image/webp`).
    Webp,
    /// Graphics Interchange Format (`image/gif`).
    Gif,
    /// Windows Bitmap (`image/bmp`).
    Bmp,
}

impl AvatarImageFormat {
    /// Returns the canonical MIME type string sent in multipart uploads.
    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
            Self::Bmp => "image/bmp",
        }
    }

    /// Returns the canonical lowercase file extension without leading dot.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
        }
    }

    /// Parses a MIME content-type header (ignoring optional `; charset=...` parameters).
    pub fn from_mime(raw: &str) -> Option<Self> {
        let base = raw.split(';').next()?.trim().to_ascii_lowercase();
        match base.as_str() {
            "image/png" => Some(Self::Png),
            "image/jpeg" | "image/jpg" => Some(Self::Jpeg),
            "image/webp" => Some(Self::Webp),
            "image/gif" => Some(Self::Gif),
            "image/bmp" | "image/x-ms-bmp" => Some(Self::Bmp),
            _ => None,
        }
    }

    /// Detects the image format from leading magic bytes, falling back to `path`'s extension.
    pub fn detect(path: Option<&Path>, bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            return Some(Self::Png);
        }
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Some(Self::Jpeg);
        }
        if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            return Some(Self::Webp);
        }
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            return Some(Self::Gif);
        }
        if bytes.starts_with(b"BM") {
            return Some(Self::Bmp);
        }

        let ext = path
            .and_then(Path::extension)
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        match ext.as_deref() {
            Some("png") => Some(Self::Png),
            Some("jpg" | "jpeg") => Some(Self::Jpeg),
            Some("webp") => Some(Self::Webp),
            Some("gif") => Some(Self::Gif),
            Some("bmp") => Some(Self::Bmp),
            _ => None,
        }
    }
}

/// Binary media upload payload prepared from a user-selected image file (avatar or server icon).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarUploadInput {
    /// Sanitized ASCII multipart filename (e.g. `"avatar.png"`).
    pub filename: String,
    /// Validated MIME content type (e.g. `"image/png"`, `"image/jpeg"`, `"image/webp"`).
    pub content_type: String,
    /// Raw encoded image bytes.
    pub data: Vec<u8>,
}

impl AvatarUploadInput {
    /// Reads an image file from `path` and validates its byte size, image format, and safe
    /// multipart filename.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::AvatarTooLarge`] when the file exceeds [`MAX_AVATAR_UPLOAD_BYTES`],
    /// [`AppError::InvalidInput`] when empty or unrecognized as a supported raster image, or
    /// [`AppError::Internal`] when the file cannot be read from disk.
    pub fn from_file(path: &Path) -> Result<Self, AppError> {
        let meta = std::fs::metadata(path).map_err(|err| AppError::Internal(err.to_string()))?;
        if meta.len() == 0 {
            return Err(AppError::InvalidInput);
        }
        if meta.len() > MAX_AVATAR_UPLOAD_BYTES as u64 {
            return Err(AppError::AvatarTooLarge);
        }
        let data = std::fs::read(path).map_err(|err| AppError::Internal(err.to_string()))?;
        Self::from_bytes(Some(path), data)
    }

    /// Validates raw image bytes and produces a normalized [`AvatarUploadInput`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError::AvatarTooLarge`] if `data` exceeds [`MAX_AVATAR_UPLOAD_BYTES`], or
    /// [`AppError::InvalidInput`] if `data` is empty or does not match a supported image format.
    pub fn from_bytes(path_hint: Option<&Path>, data: Vec<u8>) -> Result<Self, AppError> {
        if data.is_empty() {
            return Err(AppError::InvalidInput);
        }
        if data.len() > MAX_AVATAR_UPLOAD_BYTES {
            return Err(AppError::AvatarTooLarge);
        }
        let format = AvatarImageFormat::detect(path_hint, &data).ok_or(AppError::InvalidInput)?;
        let filename = sanitize_multipart_filename(path_hint, format);
        Ok(Self {
            filename,
            content_type: format.mime_type().to_owned(),
            data,
        })
    }
}

/// Locally resolved media image asset ready for UI rendering (user avatar or server icon).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvatarAsset {
    /// Immutable cached image file on local disk.
    File(PathBuf),
    /// In-memory encoded image bytes (used by mock runtimes or when disk cache is unavailable).
    Bytes {
        /// Normalized MIME content type (e.g. `"image/jpeg"`, `"image/png"`).
        content_type: String,
        /// Raw encoded image payload.
        data: Arc<[u8]>,
    },
}

/// Returns `true` when `media_ref` is either a safe bare media object name (matching Protocol v2
/// `/api/v2/media/:file`) or a well-formed external `http://` / `https://` media URL.
pub fn is_valid_media_ref(media_ref: &str) -> bool {
    let trimmed = media_ref.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        return !rest.is_empty()
            && !trimmed
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control());
    }
    trimmed.len() <= 255
        && trimmed != "."
        && trimmed != ".."
        && !trimmed.contains("..")
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

// Normalizes the multipart filename to safe ASCII so servers never reject non-ASCII or quoted paths.
fn sanitize_multipart_filename(path_hint: Option<&Path>, format: AvatarImageFormat) -> String {
    let ext = format.extension();
    let Some(stem) = path_hint.and_then(Path::file_stem).and_then(|s| s.to_str()) else {
        return format!("avatar.{ext}");
    };

    let cleaned: String = stem
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(48)
        .collect();
    if cleaned.is_empty() {
        format!("avatar.{ext}")
    } else {
        format!("{cleaned}.{ext}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_all_supported_avatar_magic_headers() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00];
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0];
        let webp = b"RIFF\x24\x00\x00\x00WEBPVP8 ";
        let gif = b"GIF89a\x01\x00";
        let bmp = b"BM\x36\x00\x00\x00";

        assert_eq!(
            AvatarImageFormat::detect(None, &png),
            Some(AvatarImageFormat::Png)
        );
        assert_eq!(
            AvatarImageFormat::detect(None, &jpeg),
            Some(AvatarImageFormat::Jpeg)
        );
        assert_eq!(
            AvatarImageFormat::detect(None, webp),
            Some(AvatarImageFormat::Webp)
        );
        assert_eq!(
            AvatarImageFormat::detect(None, gif),
            Some(AvatarImageFormat::Gif)
        );
        assert_eq!(
            AvatarImageFormat::detect(None, bmp),
            Some(AvatarImageFormat::Bmp)
        );
    }

    #[test]
    fn sanitizes_non_ascii_and_unsafe_filenames() {
        let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x01];
        let input =
            AvatarUploadInput::from_bytes(Some(Path::new("/tmp/我的头像.png")), png.clone())
                .expect("valid png");
        assert_eq!(input.filename, "avatar.png");
        assert_eq!(input.content_type, "image/png");

        let ascii = AvatarUploadInput::from_bytes(Some(Path::new("/tmp/my_pic 01.png")), png)
            .expect("valid ascii png");
        assert_eq!(ascii.filename, "my_pic01.png");
    }

    #[test]
    fn enforces_ten_mib_upload_cap() {
        let mut oversized = vec![0xFF, 0xD8, 0xFF, 0xE0];
        oversized.resize(MAX_AVATAR_UPLOAD_BYTES + 1, 0);
        assert_eq!(
            AvatarUploadInput::from_bytes(None, oversized),
            Err(AppError::AvatarTooLarge)
        );

        let mut exact = vec![0xFF, 0xD8, 0xFF, 0xE0];
        exact.resize(MAX_AVATAR_UPLOAD_BYTES, 0);
        assert!(AvatarUploadInput::from_bytes(None, exact).is_ok());
    }

    #[test]
    fn validates_bare_and_external_media_refs() {
        assert!(is_valid_media_ref("731928371.jpg"));
        assert!(is_valid_media_ref("avatar_1-2.webp"));
        assert!(is_valid_media_ref(
            "https://cdn.zephyrvox.top/avatars/abc.webp"
        ));
        assert!(!is_valid_media_ref(""));
        assert!(!is_valid_media_ref("../secret.jpg"));
        assert!(!is_valid_media_ref("sub/731.jpg"));
        assert!(!is_valid_media_ref("sub\\731.jpg"));
        assert!(!is_valid_media_ref("https://"));
        assert!(!is_valid_media_ref("https://cdn.example.com/bad space.png"));
    }
}
