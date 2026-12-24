//! Client-local workspace background image import, fast separable blur, and GPU texture lifecycle.
//!
//! Keeps all file I/O, decoding, resizing, and blurring strictly off the GPUI foreground thread,
//! proactively evicts replaced textures via `cx.drop_image(...)` to avoid VRAM accumulation, and
//! drops the transient CPU pixel buffer as soon as the Appearance settings overlay closes.

use crate::app::{ActiveOverlay, AppStore};
use client_core::model::{
    BackgroundSettings, DEFAULT_BACKGROUND_BLUR_PX, DEFAULT_BACKGROUND_OPACITY,
    MAX_BACKGROUND_BLUR_PX, MAX_BACKGROUND_OPACITY, MIN_BACKGROUND_OPACITY,
};
use client_platform::write_file_atomic;
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::{Context, PathPromptOptions, RenderImage, Task, Window};
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageDecoder as _, ImageEncoder as _, ImageReader, RgbaImage};
use rust_i18n::t;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Canonical normalized wallpaper filename written under `<data_dir>/backgrounds/`.
pub const CANONICAL_WALLPAPER_FILENAME: &str = "wallpaper.png";

// Maximum accepted raw input image size (`32 MiB`) before decoding.
const MAX_BACKGROUND_FILE_BYTES: u64 = 32 * 1024 * 1024;

// Maximum accepted source pixel dimension on either axis to guard against decompression bombs.
const MAX_BACKGROUND_DECODE_DIMENSION: u32 = 16_384;

// Maximum long-edge resolution retained after import so 4K/8K photos stay compact in RAM and disk.
const MAX_BACKGROUND_EDGE_PX: u32 = 2560;

// Blur threshold above which a 2× downscale precedes the 3-pass separable blur, reducing work and
// GPU texture footprint by 4× with visually indistinguishable softness.
const BLUR_HALF_RES_THRESHOLD_PX: f32 = 4.0;

// Debounce window while dragging the blur slider before running a background re-blur pass.
const BLUR_DEBOUNCE_DELAY: Duration = Duration::from_millis(45);

// Errors returned while validating, decoding, or saving a custom background image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackgroundImageError {
    FileTooLarge,
    UnsupportedOrCorrupt,
    IoFailed,
}

// Owned runtime state for the active workspace wallpaper texture and transient blur cache.
pub(super) struct BackgroundState {
    backgrounds_dir: PathBuf,
    render_image: Option<Arc<RenderImage>>,
    source_rgba: Option<Arc<RgbaImage>>,
    importing: bool,
    generation: u64,
    blur_task: Option<Task<()>>,
}

impl BackgroundState {
    /// Creates an empty [`BackgroundState`] rooted at `backgrounds_dir` (allocates zero images).
    pub(super) fn new(backgrounds_dir: PathBuf) -> Self {
        Self {
            backgrounds_dir,
            render_image: None,
            source_rgba: None,
            importing: false,
            generation: 0,
            blur_task: None,
        }
    }

    pub(super) fn render_image(&self) -> Option<Arc<RenderImage>> {
        self.render_image.clone()
    }

    pub(super) fn is_importing(&self) -> bool {
        self.importing
    }

    // Advances and returns the monotonic task generation used to discard stale async results.
    fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    // Resolves a relative wallpaper filename under `backgrounds_dir`.
    fn resolved_path(&self, filename: &str) -> Option<PathBuf> {
        if self.backgrounds_dir.as_os_str().is_empty() || filename.is_empty() {
            return None;
        }
        Some(self.backgrounds_dir.join(filename))
    }

    // Swaps in a freshly built `RenderImage` and explicitly evicts any displaced GPU texture.
    fn replace_render_image<T>(&mut self, next: Option<Arc<RenderImage>>, cx: &mut Context<T>) {
        if let Some(old) = std::mem::replace(&mut self.render_image, next) {
            cx.drop_image(old, None);
        }
    }

    // Drops the transient CPU-side RGBA pixel buffer once Appearance settings are no longer open.
    pub(super) fn release_source_cache(&mut self) {
        self.source_rgba = None;
    }

    // Cancels pending work, clears cached buffers, and evicts any mounted wallpaper texture.
    fn reset<T>(&mut self, cx: &mut Context<T>) {
        self.next_generation();
        self.importing = false;
        self.blur_task = None;
        self.source_rgba = None;
        self.replace_render_image(None, cx);
    }
}

impl AppStore {
    /// Returns the persisted device-local custom background image settings.
    pub fn background_settings(&self) -> &BackgroundSettings {
        &self.background
    }

    /// Returns the ready-to-paint GPU wallpaper texture when a custom background is active.
    pub fn workspace_background_image(&self) -> Option<Arc<RenderImage>> {
        self.background_state.render_image()
    }

    /// Returns whether the workspace should render translucent layered surfaces over an active
    /// background image (`true` only once the wallpaper texture is ready to paint).
    pub fn has_workspace_background(&self) -> bool {
        self.background_state.render_image.is_some()
    }

    /// Returns the active wallpaper opacity (`0.10..=1.0`) when a ready wallpaper texture is
    /// mounted, or `None` when the workspace should paint standard opaque theme surfaces.
    pub fn workspace_background_opacity(&self) -> Option<f32> {
        self.has_workspace_background()
            .then_some(self.background.opacity)
    }

    /// Returns whether a background image import task is currently running.
    pub fn is_background_importing(&self) -> bool {
        self.background_state.is_importing()
    }

    /// Loads the persisted wallpaper asynchronously during startup without blocking first paint.
    pub(super) fn ensure_startup_background_loaded(&mut self, cx: &mut Context<Self>) {
        let Some(filename) = self.background.image_file.clone() else {
            return;
        };
        let Some(path) = self.background_state.resolved_path(&filename) else {
            return;
        };
        let blur_px = self.background.blur_px;
        let task_gen = self.background_state.next_generation();

        cx.spawn(async move |weak, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { load_stored_wallpaper_render(&path, blur_px) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.background_state.generation != task_gen {
                    return;
                }
                match loaded {
                    Ok(render_image) => {
                        this.background_state
                            .replace_render_image(Some(render_image), cx);
                        cx.notify();
                    }
                    Err(err) => {
                        tracing::warn!(
                            target: "desktop_native::background",
                            ?err,
                            filename = %filename,
                            "persisted workspace background could not be loaded; resetting"
                        );
                        this.background.image_file = None;
                        this.persist_settings();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Opens the OS file picker to import a new local workspace background image.
    pub fn pick_background_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.background_state.importing {
            return;
        }
        let prompt = t!("app.personal_settings.background_pick_prompt").to_string();
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        let window_handle = window.window_handle();

        cx.spawn(async move |weak, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(src_path) = paths.into_iter().next() else {
                return;
            };

            let started = weak
                .update(cx, |this, cx| {
                    let dst_path = this
                        .background_state
                        .resolved_path(CANONICAL_WALLPAPER_FILENAME)?;
                    let previous_file = this
                        .background
                        .image_file
                        .clone()
                        .filter(|old| old != CANONICAL_WALLPAPER_FILENAME)
                        .and_then(|old| this.background_state.resolved_path(&old));
                    this.background_state.importing = true;
                    this.background_state.blur_task = None;
                    let task_gen = this.background_state.next_generation();
                    let blur_px = this.background.blur_px;
                    cx.notify();
                    Some((dst_path, previous_file, task_gen, blur_px))
                })
                .ok()
                .flatten();

            let Some((dst_path, previous_file, task_gen, blur_px)) = started else {
                return;
            };

            let imported = cx
                .background_executor()
                .spawn(async move {
                    let result = import_wallpaper_file(&src_path, &dst_path, blur_px);
                    if result.is_ok()
                        && let Some(old_path) = previous_file
                    {
                        let _ = std::fs::remove_file(old_path);
                    }
                    result
                })
                .await;

            let error_msg: Option<String> = weak
                .update(cx, |this, cx| {
                    if this.background_state.generation != task_gen {
                        return None;
                    }
                    this.background_state.importing = false;
                    match imported {
                        Ok((source_rgba, render_image)) => {
                            this.background.image_file =
                                Some(CANONICAL_WALLPAPER_FILENAME.to_owned());
                            this.background_state
                                .replace_render_image(Some(render_image), cx);
                            if matches!(this.active_overlay, ActiveOverlay::AppSettings(_)) {
                                this.background_state.source_rgba = Some(source_rgba);
                            }
                            this.persist_settings();
                            cx.notify();
                            None
                        }
                        Err(err) => {
                            cx.notify();
                            Some(background_error_message(err))
                        }
                    }
                })
                .ok()
                .flatten();

            if let Some(msg) = error_msg {
                let _ = window_handle.update(cx, |_, window, cx| {
                    window.push_notification(Notification::error(msg), cx);
                });
            }
        })
        .detach();
    }

    /// Updates wallpaper visibility blended over the active theme background (`0.10..=1.0`).
    pub fn set_background_opacity(&mut self, opacity: f32, cx: &mut Context<Self>) {
        let clamped = if opacity.is_finite() {
            opacity.clamp(MIN_BACKGROUND_OPACITY, MAX_BACKGROUND_OPACITY)
        } else {
            DEFAULT_BACKGROUND_OPACITY
        };
        if (self.background.opacity - clamped).abs() < 0.0005 {
            return;
        }
        self.background.opacity = clamped;
        self.persist_settings();
        cx.notify();
    }

    /// Updates wallpaper blur radius (`0..=24` px) and schedules a debounced off-thread re-blur.
    pub fn set_background_blur(&mut self, blur_px: f32, cx: &mut Context<Self>) {
        let normalized = if blur_px.is_finite() {
            blur_px.clamp(0.0, MAX_BACKGROUND_BLUR_PX).round()
        } else {
            DEFAULT_BACKGROUND_BLUR_PX
        };
        if (self.background.blur_px - normalized).abs() < 0.01 {
            return;
        }
        self.background.blur_px = normalized;
        self.persist_settings();
        cx.notify();

        let Some(filename) = self.background.image_file.clone() else {
            return;
        };
        let Some(path) = self.background_state.resolved_path(&filename) else {
            return;
        };
        let cached_source = self.background_state.source_rgba.clone();
        let task_gen = self.background_state.next_generation();

        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(BLUR_DEBOUNCE_DELAY).await;

            let blurred = cx
                .background_executor()
                .spawn(async move {
                    let source = match cached_source {
                        Some(img) => img,
                        None => Arc::new(decode_wallpaper_from_path(&path)?),
                    };
                    let render = build_render_image(source.as_ref(), normalized);
                    Ok::<_, BackgroundImageError>((source, render))
                })
                .await;

            let _ = weak.update(cx, |this, cx| {
                if this.background_state.generation != task_gen {
                    return;
                }
                this.background_state.blur_task = None;
                if let Ok((source, render_image)) = blurred {
                    this.background_state
                        .replace_render_image(Some(render_image), cx);
                    if matches!(this.active_overlay, ActiveOverlay::AppSettings(_)) {
                        this.background_state.source_rgba = Some(source);
                    }
                    cx.notify();
                }
            });
        });
        self.background_state.blur_task = Some(task);
    }

    /// Removes the active workspace background image, releases GPU/CPU buffers, and deletes the
    /// local copy under `backgrounds/`.
    pub fn clear_background_image(&mut self, cx: &mut Context<Self>) {
        let old_path = self
            .background
            .image_file
            .take()
            .and_then(|name| self.background_state.resolved_path(&name));
        self.background_state.reset(cx);
        self.persist_settings();
        cx.notify();

        if let Some(path) = old_path {
            cx.background_executor()
                .spawn(async move {
                    let _ = std::fs::remove_file(path);
                })
                .detach();
        }
    }
}

// Maps background import failures to localized user-facing notification strings.
fn background_error_message(err: BackgroundImageError) -> String {
    match err {
        BackgroundImageError::FileTooLarge => {
            t!("app.personal_settings.background_err_too_large").to_string()
        }
        BackgroundImageError::UnsupportedOrCorrupt => {
            t!("app.personal_settings.background_err_invalid").to_string()
        }
        BackgroundImageError::IoFailed => t!("app.personal_settings.background_err_io").to_string(),
    }
}

// Decodes a user-selected source file, caps resolution, atomically writes the normalized local
// copy to `dst_path`, and produces both the cached RGBA source and blurred GPUI `RenderImage`.
fn import_wallpaper_file(
    src_path: &Path,
    dst_path: &Path,
    blur_px: f32,
) -> Result<(Arc<RgbaImage>, Arc<RenderImage>), BackgroundImageError> {
    let source = decode_wallpaper_from_path(src_path)?;
    let encoded = encode_rgba_png(&source)?;
    write_file_atomic(dst_path, &encoded, false).map_err(|_| BackgroundImageError::IoFailed)?;
    let render = build_render_image(&source, blur_px);
    Ok((Arc::new(source), render))
}

// Loads an already-normalized wallpaper from `<data_dir>/backgrounds/` and builds its GPU image.
fn load_stored_wallpaper_render(
    path: &Path,
    blur_px: f32,
) -> Result<Arc<RenderImage>, BackgroundImageError> {
    let source = decode_wallpaper_from_path(path)?;
    Ok(build_render_image(&source, blur_px))
}

// Reads a local image file with size checks and normalizes it into an oriented RGBA buffer.
fn decode_wallpaper_from_path(path: &Path) -> Result<RgbaImage, BackgroundImageError> {
    let meta = std::fs::metadata(path).map_err(|_| BackgroundImageError::IoFailed)?;
    if meta.len() == 0 {
        return Err(BackgroundImageError::UnsupportedOrCorrupt);
    }
    if meta.len() > MAX_BACKGROUND_FILE_BYTES {
        return Err(BackgroundImageError::FileTooLarge);
    }
    let bytes = std::fs::read(path).map_err(|_| BackgroundImageError::IoFailed)?;
    decode_and_normalize_wallpaper(&bytes)
}

/// Decodes raw image bytes (PNG/JPEG/WebP/BMP/GIF), applies EXIF orientation, and caps the long
/// edge to [`MAX_BACKGROUND_EDGE_PX`] while preserving aspect ratio.
pub(crate) fn decode_and_normalize_wallpaper(
    bytes: &[u8],
) -> Result<RgbaImage, BackgroundImageError> {
    if bytes.is_empty() {
        return Err(BackgroundImageError::UnsupportedOrCorrupt);
    }
    if bytes.len() as u64 > MAX_BACKGROUND_FILE_BYTES {
        return Err(BackgroundImageError::FileTooLarge);
    }
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| BackgroundImageError::UnsupportedOrCorrupt)?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|_| BackgroundImageError::UnsupportedOrCorrupt)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(BackgroundImageError::UnsupportedOrCorrupt);
    }
    if width > MAX_BACKGROUND_DECODE_DIMENSION || height > MAX_BACKGROUND_DECODE_DIMENSION {
        return Err(BackgroundImageError::FileTooLarge);
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder)
        .map_err(|_| BackgroundImageError::UnsupportedOrCorrupt)?;
    decoded.apply_orientation(orientation);
    let (w, h) = (decoded.width(), decoded.height());
    if w.max(h) > MAX_BACKGROUND_EDGE_PX {
        decoded = decoded.resize(
            MAX_BACKGROUND_EDGE_PX,
            MAX_BACKGROUND_EDGE_PX,
            FilterType::Lanczos3,
        );
    }
    Ok(decoded.into_rgba8())
}

// Encodes a normalized RGBA wallpaper using fast PNG compression for local disk storage.
fn encode_rgba_png(image: &RgbaImage) -> Result<Vec<u8>, BackgroundImageError> {
    let mut out = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Sub);
    encoder
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|_| BackgroundImageError::IoFailed)?;
    Ok(out)
}

/// Applies optional fast Gaussian-approximating blur and converts RGBA8 into GPUI's BGRA8
/// [`RenderImage`] format.
pub(crate) fn build_render_image(source: &RgbaImage, blur_px: f32) -> Arc<RenderImage> {
    let sigma = if blur_px.is_finite() {
        blur_px.clamp(0.0, MAX_BACKGROUND_BLUR_PX)
    } else {
        0.0
    };
    let mut rgba = if sigma < 0.5 {
        source.clone()
    } else if sigma >= BLUR_HALF_RES_THRESHOLD_PX && source.width() >= 256 && source.height() >= 256
    {
        let half_w = (source.width() / 2).max(1);
        let half_h = (source.height() / 2).max(1);
        let small = imageops::resize(source, half_w, half_h, FilterType::Triangle);
        fast_gaussian_blur_rgba(&small, sigma * 0.5)
    } else {
        fast_gaussian_blur_rgba(source, sigma)
    };
    // GPUI's `RenderImage` stores frame pixels in BGRA byte order.
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(rgba)]))
}

// Peter Kovesi's 3-pass box-width decomposition approximating a Gaussian of standard deviation `sigma`.
fn three_pass_box_radii(sigma: f32) -> [usize; 3] {
    if !sigma.is_finite() || sigma <= 0.0 {
        return [0, 0, 0];
    }
    let w_ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let mut wl = (w_ideal.floor() as isize).max(1);
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wu = wl + 2;
    let wl_f = wl as f32;
    let m_ideal =
        (12.0 * sigma * sigma - 3.0 * wl_f * wl_f - 12.0 * wl_f - 9.0) / (-4.0 * wl_f - 4.0);
    let m = (m_ideal.round() as isize).clamp(0, 3) as usize;
    let r_lo = ((wl - 1) / 2).max(0) as usize;
    let r_hi = ((wu - 1) / 2).max(0) as usize;
    [
        if 0 < m { r_lo } else { r_hi },
        if 1 < m { r_lo } else { r_hi },
        if 2 < m { r_lo } else { r_hi },
    ]
}

/// Performs an `O(width * height)` 3-pass separable box blur approximating a true Gaussian blur
/// with clamped borders (zero dark edge vignetting).
pub(crate) fn fast_gaussian_blur_rgba(source: &RgbaImage, sigma: f32) -> RgbaImage {
    let w = source.width() as usize;
    let h = source.height() as usize;
    if w == 0 || h == 0 {
        return source.clone();
    }
    let radii = three_pass_box_radii(sigma);
    if radii == [0, 0, 0] {
        return source.clone();
    }

    let mut cur = source.as_raw().to_vec();
    let mut tmp = vec![0u8; cur.len()];

    for radius in radii {
        if radius == 0 {
            continue;
        }
        box_blur_horizontal(&cur, &mut tmp, w, h, radius);
        box_blur_vertical(&tmp, &mut cur, w, h, radius);
    }

    RgbaImage::from_raw(source.width(), source.height(), cur)
        .expect("blur buffer length matches RGBA image dimensions")
}

// Runs one horizontal sliding-window box-blur pass with edge clamping over packed RGBA8 pixels.
fn box_blur_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let window = (2 * radius + 1) as u32;
    let half = window / 2;
    let last_x = w - 1;

    for y in 0..h {
        let row = y * w * 4;
        let first = row;
        let last = row + last_x * 4;

        let mut acc = [
            src[first] as u32 * (radius as u32 + 1),
            src[first + 1] as u32 * (radius as u32 + 1),
            src[first + 2] as u32 * (radius as u32 + 1),
            src[first + 3] as u32 * (radius as u32 + 1),
        ];
        for i in 1..=radius {
            let px_idx = row + i.min(last_x) * 4;
            acc[0] += src[px_idx] as u32;
            acc[1] += src[px_idx + 1] as u32;
            acc[2] += src[px_idx + 2] as u32;
            acc[3] += src[px_idx + 3] as u32;
        }

        for x in 0..w {
            let out = row + x * 4;
            dst[out] = ((acc[0] + half) / window) as u8;
            dst[out + 1] = ((acc[1] + half) / window) as u8;
            dst[out + 2] = ((acc[2] + half) / window) as u8;
            dst[out + 3] = ((acc[3] + half) / window) as u8;

            let add_idx = if x + radius < last_x {
                row + (x + radius + 1) * 4
            } else {
                last
            };
            let sub_idx = if x >= radius {
                row + (x - radius) * 4
            } else {
                first
            };
            acc[0] = acc[0] + src[add_idx] as u32 - src[sub_idx] as u32;
            acc[1] = acc[1] + src[add_idx + 1] as u32 - src[sub_idx + 1] as u32;
            acc[2] = acc[2] + src[add_idx + 2] as u32 - src[sub_idx + 2] as u32;
            acc[3] = acc[3] + src[add_idx + 3] as u32 - src[sub_idx + 3] as u32;
        }
    }
}

// Runs one vertical sliding-window box-blur pass with edge clamping over packed RGBA8 pixels.
fn box_blur_vertical(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let window = (2 * radius + 1) as u32;
    let half = window / 2;
    let stride = w * 4;
    let last_y = h - 1;

    for x in 0..w {
        let col = x * 4;
        let first = col;
        let last = last_y * stride + col;

        let mut acc = [
            src[first] as u32 * (radius as u32 + 1),
            src[first + 1] as u32 * (radius as u32 + 1),
            src[first + 2] as u32 * (radius as u32 + 1),
            src[first + 3] as u32 * (radius as u32 + 1),
        ];
        for i in 1..=radius {
            let px_idx = i.min(last_y) * stride + col;
            acc[0] += src[px_idx] as u32;
            acc[1] += src[px_idx + 1] as u32;
            acc[2] += src[px_idx + 2] as u32;
            acc[3] += src[px_idx + 3] as u32;
        }

        for y in 0..h {
            let out = y * stride + col;
            dst[out] = ((acc[0] + half) / window) as u8;
            dst[out + 1] = ((acc[1] + half) / window) as u8;
            dst[out + 2] = ((acc[2] + half) / window) as u8;
            dst[out + 3] = ((acc[3] + half) / window) as u8;

            let add_idx = if y + radius < last_y {
                (y + radius + 1) * stride + col
            } else {
                last
            };
            let sub_idx = if y >= radius {
                (y - radius) * stride + col
            } else {
                first
            };
            acc[0] = acc[0] + src[add_idx] as u32 - src[sub_idx] as u32;
            acc[1] = acc[1] + src[add_idx + 1] as u32 - src[sub_idx + 1] as u32;
            acc[2] = acc[2] + src[add_idx + 2] as u32 - src[sub_idx + 2] as u32;
            acc[3] = acc[3] + src[add_idx + 3] as u32 - src[sub_idx + 3] as u32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn fast_blur_preserves_uniform_color_without_edge_vignetting() {
        let uniform = RgbaImage::from_pixel(64, 48, Rgba([42, 180, 210, 255]));
        let blurred = fast_gaussian_blur_rgba(&uniform, 12.0);
        assert_eq!(blurred.dimensions(), (64, 48));
        for px in blurred.pixels() {
            assert_eq!(*px, Rgba([42, 180, 210, 255]));
        }
    }

    #[test]
    fn fast_blur_smooths_sharp_impulse_and_spreads_energy_to_neighbors() {
        let mut img = RgbaImage::from_pixel(33, 33, Rgba([0, 0, 0, 255]));
        img.put_pixel(16, 16, Rgba([255, 255, 255, 255]));
        let blurred = fast_gaussian_blur_rgba(&img, 4.0);
        let center = blurred.get_pixel(16, 16)[0];
        let neighbor = blurred.get_pixel(17, 16)[0];
        let far = blurred.get_pixel(0, 0)[0];
        assert!(center < 255 && center > 0);
        assert!(neighbor > 0 && neighbor <= center);
        assert_eq!(far, 0);
    }

    #[test]
    fn decode_and_normalize_wallpaper_round_trips_png_and_rejects_empty_bytes() {
        assert_eq!(
            decode_and_normalize_wallpaper(&[]),
            Err(BackgroundImageError::UnsupportedOrCorrupt)
        );

        let src = RgbaImage::from_pixel(120, 80, Rgba([12, 34, 56, 255]));
        let encoded = encode_rgba_png(&src).expect("encode png");
        let decoded = decode_and_normalize_wallpaper(&encoded).expect("decode png");
        assert_eq!(decoded.dimensions(), (120, 80));
        assert_eq!(*decoded.get_pixel(0, 0), Rgba([12, 34, 56, 255]));
    }

    #[test]
    fn build_render_image_converts_rgba_to_bgra_frame() {
        let src = RgbaImage::from_pixel(16, 16, Rgba([10, 20, 200, 255]));
        let render = build_render_image(&src, 0.0);
        let size = render.size(0);
        assert_eq!(size.width.0, 16);
        assert_eq!(size.height.0, 16);
    }
}
