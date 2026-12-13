//! Pure avatar upload validation, MIME detection, filename sanitization, and asset types.

use crate::model::AppError;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Default public URL base path for server-hosted avatar objects.
pub const DEFAULT_AVATAR_BASE_PATH: &str = "/api/v1/avatars";

/// Client-side upper bound on avatar file uploads (`10 MiB`), matching `CommunityServer`'s default.
pub const MAX_AVATAR_UPLOAD_BYTES: usize = 10 * 1024 * 1024;

/// Supported raster image formats accepted by `CommunityServer`'s avatar transcoder.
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
    /// Tagged Image File Format (`image/tiff`).
    Tiff,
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
            Self::Tiff => "image/tiff",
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
            Self::Tiff => "tiff",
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
            "image/tiff" | "image/x-tiff" => Some(Self::Tiff),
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
        if bytes.starts_with(&[0x49, 0x49, 0x2A, 0x00])
            || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
        {
            return Some(Self::Tiff);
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
            Some("tif" | "tiff") => Some(Self::Tiff),
            _ => None,
        }
    }
}

/// Binary avatar upload payload prepared from a user-selected image file.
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

/// Locally resolved avatar image asset ready for UI rendering.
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

/// Returns `true` when `filename` is a safe bare avatar object name without traversal characters.
pub fn is_valid_avatar_filename(filename: &str) -> bool {
    !filename.is_empty()
        && !filename.contains("..")
        && filename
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
        let tiff = [0x49, 0x49, 0x2A, 0x00, 0x08];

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
        assert_eq!(
            AvatarImageFormat::detect(None, &tiff),
            Some(AvatarImageFormat::Tiff)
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
    fn validates_bare_avatar_filenames() {
        assert!(is_valid_avatar_filename("731928371.jpg"));
        assert!(is_valid_avatar_filename("avatar_1-2.webp"));
        assert!(!is_valid_avatar_filename(""));
        assert!(!is_valid_avatar_filename("../secret.jpg"));
        assert!(!is_valid_avatar_filename("sub/731.jpg"));
        assert!(!is_valid_avatar_filename("sub\\731.jpg"));
    }
}
