//! Interactive circular/square avatar and icon cropper modal built on `gpui-kit` primitives.
//!
//! Splits pure cropper viewport geometry and pixel export (`AvatarCropViewport`,
//! `LoadedCropImage`, `load_crop_image_from_path`, `export_cropped_avatar`) from the GPUI
//! interactive stage (`AvatarCropperView`, `open_avatar_cropper_dialog`) so coordinate math and
//! image transcoding remain unit-testable without a window.

use crate::ui::components::hover::{HoverButtonKind, hover_button};
use crate::ui::dialogs::{
    STANDARD_DIALOG_WIDTH, standard_dialog_footer_loading, standard_dialog_loading,
};
use client_core::model::{AppError, AvatarImageFormat, AvatarUploadInput, MAX_AVATAR_UPLOAD_BYTES};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::ButtonVariant,
    h_flex,
    notification::Notification,
    slider::{Slider, SliderEvent, SliderState},
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, PathBuilder, Pixels, Point,
    Render, RenderImage, ScrollDelta, ScrollEvent, SharedString, Styled as _, Subscription, Window,
    canvas, div, img, point, prelude::FluentBuilder as _, px,
};
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder as _, ImageFormat, ImageReader};
use rust_i18n::t;
use std::io::Cursor;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

/// Callback invoked with the cropped [`AvatarUploadInput`] when the user confirms.
type CropConfirmCallback = Rc<dyn Fn(AvatarUploadInput, &mut Window, &mut App)>;

/// Diameter of the circular crop aperture in logical pixels.
pub const AVATAR_CROP_VIEWPORT_SIZE: f32 = 248.0;

/// Padding around the circular crop aperture inside the interactive stage.
const AVATAR_CROP_STAGE_PADDING: f32 = 24.0;

/// Minimum zoom multiplier where the shorter image edge fits the crop aperture exactly.
pub const AVATAR_CROP_MIN_ZOOM: f32 = 1.0;

/// Maximum zoom multiplier supported by the cropper slider and scroll wheel.
pub const AVATAR_CROP_MAX_ZOOM: f32 = 4.0;

/// Step increment used by the zoom slider and toolbar zoom buttons.
const AVATAR_CROP_ZOOM_STEP: f32 = 0.05;

/// Step increment applied when clicking the zoom-in / zoom-out toolbar buttons.
const AVATAR_CROP_BUTTON_ZOOM_DELTA: f32 = 0.25;

/// Default exported square avatar edge length in pixels.
pub const AVATAR_CROP_OUTPUT_SIZE: u32 = 512;

/// Maximum pixel length of either edge for the downscaled interactive preview bitmap.
const MAX_CROP_PREVIEW_EDGE: u32 = 1024;

/// Safety cap on decoded image dimensions to reject decompression bombs before pixel allocation.
const MAX_SOURCE_DECODE_DIMENSION: u32 = 16_384;

/// Square crop region expressed in oriented source-image pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropRect {
    /// Left pixel coordinate of the square crop region.
    pub x: u32,
    /// Top pixel coordinate of the square crop region.
    pub y: u32,
    /// Width and height of the square crop region in pixels.
    pub size: u32,
}

/// Pure pan, zoom, and 90-degree rotation state machine for a square/circular crop aperture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AvatarCropViewport {
    src_width: u32,
    src_height: u32,
    viewport_size: f32,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    quarter_turns: u8,
}

impl AvatarCropViewport {
    /// Creates a centered viewport covering `viewport_size` with an image of `(src_width, src_height)`.
    ///
    /// Dimensions smaller than `1` are clamped up to `1` so division-by-zero cannot occur.
    pub fn new(src_width: u32, src_height: u32, viewport_size: f32) -> Self {
        Self {
            src_width: src_width.max(1),
            src_height: src_height.max(1),
            viewport_size: viewport_size.max(1.0),
            zoom: AVATAR_CROP_MIN_ZOOM,
            pan_x: 0.0,
            pan_y: 0.0,
            quarter_turns: 0,
        }
    }

    /// Returns the source dimensions after applying the current clockwise 90-degree rotation count.
    pub const fn oriented_dimensions(&self) -> (u32, u32) {
        if self.quarter_turns % 2 == 1 {
            (self.src_height, self.src_width)
        } else {
            (self.src_width, self.src_height)
        }
    }

    /// Returns the current zoom multiplier in `[AVATAR_CROP_MIN_ZOOM, AVATAR_CROP_MAX_ZOOM]`.
    pub const fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Returns the horizontal and vertical pan offsets from center in logical viewport pixels.
    pub const fn pan(&self) -> (f32, f32) {
        (self.pan_x, self.pan_y)
    }

    /// Returns the number of clockwise 90-degree rotations in `0..4`.
    pub const fn quarter_turns(&self) -> u8 {
        self.quarter_turns
    }

    /// Returns the scale factor that fits the shorter oriented image edge to `viewport_size`.
    pub fn base_cover_scale(&self) -> f32 {
        let (w, h) = self.oriented_dimensions();
        let min_edge = w.min(h) as f32;
        self.viewport_size / min_edge
    }

    /// Returns the active display scale factor (`base_cover_scale * zoom`).
    pub fn effective_scale(&self) -> f32 {
        self.base_cover_scale() * self.zoom
    }

    /// Returns the rendered `(width, height)` of the image in logical viewport pixels.
    pub fn display_size(&self) -> (f32, f32) {
        let (w, h) = self.oriented_dimensions();
        let scale = self.effective_scale();
        (w as f32 * scale, h as f32 * scale)
    }

    /// Returns the maximum symmetric `(max_pan_x, max_pan_y)` offsets that keep the aperture full.
    pub fn pan_bounds(&self) -> (f32, f32) {
        let (disp_w, disp_h) = self.display_size();
        (
            ((disp_w - self.viewport_size) * 0.5).max(0.0),
            ((disp_h - self.viewport_size) * 0.5).max(0.0),
        )
    }

    /// Translates the image by `(dx, dy)` logical pixels and clamps inside the crop aperture.
    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.pan_x += dx;
        self.pan_y += dy;
        self.clamp_pan();
    }

    /// Sets `zoom` while keeping the image pixel under the aperture center anchored.
    pub fn set_zoom(&mut self, zoom: f32) {
        let next_zoom = zoom.clamp(AVATAR_CROP_MIN_ZOOM, AVATAR_CROP_MAX_ZOOM);
        let ratio = next_zoom / self.zoom;
        self.zoom = next_zoom;
        self.pan_x *= ratio;
        self.pan_y *= ratio;
        self.clamp_pan();
    }

    /// Rotates the image 90 degrees clockwise and rotates the active pan vector accordingly.
    pub fn rotate_cw(&mut self) {
        self.quarter_turns = (self.quarter_turns + 1) % 4;
        let (old_x, old_y) = (self.pan_x, self.pan_y);
        self.pan_x = -old_y;
        self.pan_y = old_x;
        self.clamp_pan();
    }

    /// Resets zoom, pan, and rotation back to the initial centered cover framing.
    pub fn reset(&mut self) {
        self.zoom = AVATAR_CROP_MIN_ZOOM;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.quarter_turns = 0;
    }

    /// Returns the top-left `(left, top)` coordinates of the image relative to the aperture origin.
    pub fn image_top_left(&self) -> (f32, f32) {
        let (disp_w, disp_h) = self.display_size();
        (
            (self.viewport_size - disp_w) * 0.5 + self.pan_x,
            (self.viewport_size - disp_h) * 0.5 + self.pan_y,
        )
    }

    /// Maps the current aperture position and zoom back to integer pixel coordinates on the oriented source.
    pub fn source_crop_rect(&self) -> CropRect {
        let (oriented_w, oriented_h) = self.oriented_dimensions();
        let scale = self.effective_scale();
        let (left, top) = self.image_top_left();
        let max_side = oriented_w.min(oriented_h);
        let side = (self.viewport_size / scale)
            .round()
            .clamp(1.0, max_side as f32) as u32;
        let max_x = oriented_w.saturating_sub(side);
        let max_y = oriented_h.saturating_sub(side);
        let x = ((-left / scale).round().max(0.0) as u32).min(max_x);
        let y = ((-top / scale).round().max(0.0) as u32).min(max_y);
        CropRect { x, y, size: side }
    }

    // Clamps pan offsets so the crop aperture never exposes empty background margins.
    fn clamp_pan(&mut self) {
        let (max_x, max_y) = self.pan_bounds();
        self.pan_x = self.pan_x.clamp(-max_x, max_x);
        self.pan_y = self.pan_y.clamp(-max_y, max_y);
    }
}

/// Decoded image payload ready for interactive cropping and final lossless export.
#[derive(Clone)]
pub struct LoadedCropImage {
    source: Arc<DynamicImage>,
    preview: Arc<DynamicImage>,
    src_width: u32,
    src_height: u32,
}

impl LoadedCropImage {
    /// Wraps an already orientation-normalized [`DynamicImage`] and builds a fast preview copy.
    pub fn from_dynamic_image(image: DynamicImage) -> Self {
        let src_width = image.width().max(1);
        let src_height = image.height().max(1);
        let preview = if src_width.max(src_height) > MAX_CROP_PREVIEW_EDGE {
            image.resize(
                MAX_CROP_PREVIEW_EDGE,
                MAX_CROP_PREVIEW_EDGE,
                FilterType::Triangle,
            )
        } else {
            image.clone()
        };
        Self {
            source: Arc::new(image),
            preview: Arc::new(preview),
            src_width,
            src_height,
        }
    }

    /// Returns the orientation-normalized width of the source image in pixels.
    pub const fn src_width(&self) -> u32 {
        self.src_width
    }

    /// Returns the orientation-normalized height of the source image in pixels.
    pub const fn src_height(&self) -> u32 {
        self.src_height
    }

    /// Returns a shared handle to the full-resolution source bitmap.
    pub fn source(&self) -> &Arc<DynamicImage> {
        &self.source
    }

    // Builds a GPUI `RenderImage` (BGRA byte order) for the preview rotated by `quarter_turns`.
    fn build_preview_render_image(&self, quarter_turns: u8) -> Arc<RenderImage> {
        let rotated = apply_quarter_turns(self.preview.as_ref(), quarter_turns);
        let mut rgba = rotated.into_rgba8();
        // GPUI's `RenderImage` stores frames in BGRA pixel order.
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Arc::new(RenderImage::new([image::Frame::new(rgba)]))
    }
}

/// Visual cutout shape rendered over the interactive crop aperture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AvatarCropShape {
    /// Circular cutout matching user avatars.
    #[default]
    Circle,
    /// Square cutout matching rectangular server icons.
    Square,
}

/// Configuration for presenting the modal avatar cropper dialog.
#[derive(Clone, Debug)]
pub struct AvatarCropperOptions {
    /// Dialog title shown in the modal header.
    pub title: SharedString,
    /// Primary confirmation button label shown in the modal footer.
    pub confirm_label: SharedString,
    /// Side length (or diameter) of the crop aperture in logical pixels.
    pub viewport_size: f32,
    /// Output square image edge length in pixels.
    pub output_size: u32,
    /// Visual shape of the crop aperture overlay.
    pub shape: AvatarCropShape,
}

impl Default for AvatarCropperOptions {
    fn default() -> Self {
        Self {
            title: t!("app.avatar_cropper.title").into(),
            confirm_label: t!("app.avatar_cropper.confirm").into(),
            viewport_size: AVATAR_CROP_VIEWPORT_SIZE,
            output_size: AVATAR_CROP_OUTPUT_SIZE,
            shape: AvatarCropShape::Circle,
        }
    }
}

impl AvatarCropperOptions {
    /// Preset configured for rectangular server icon uploads.
    pub fn server_icon() -> Self {
        Self {
            title: t!("app.avatar_cropper.server_icon_title").into(),
            shape: AvatarCropShape::Square,
            ..Self::default()
        }
    }
}

/// Validates, decodes, and EXIF-normalizes an image file on disk for avatar cropping.
///
/// # Errors
///
/// Returns [`AppError::AvatarTooLarge`] when the file exceeds [`MAX_AVATAR_UPLOAD_BYTES`] or its
/// dimensions exceed `16384×16384`, [`AppError::InvalidInput`] when empty or unsupported, or
/// [`AppError::Internal`] when the file cannot be read.
pub fn load_crop_image_from_path(path: &Path) -> Result<LoadedCropImage, AppError> {
    let meta = std::fs::metadata(path).map_err(|err| AppError::Internal(err.to_string()))?;
    if meta.len() == 0 {
        return Err(AppError::InvalidInput);
    }
    if meta.len() > MAX_AVATAR_UPLOAD_BYTES as u64 {
        return Err(AppError::AvatarTooLarge);
    }
    let data = std::fs::read(path).map_err(|err| AppError::Internal(err.to_string()))?;
    load_crop_image_from_bytes(Some(path), &data)
}

/// Validates, decodes, and EXIF-normalizes raw encoded image bytes for avatar cropping.
///
/// # Errors
///
/// Returns [`AppError::AvatarTooLarge`] when `data` exceeds [`MAX_AVATAR_UPLOAD_BYTES`] or decoded
/// dimensions exceed `16384×16384`, or [`AppError::InvalidInput`] when empty, unrecognized, or
/// corrupt.
pub fn load_crop_image_from_bytes(
    path_hint: Option<&Path>,
    data: &[u8],
) -> Result<LoadedCropImage, AppError> {
    if data.is_empty() {
        return Err(AppError::InvalidInput);
    }
    if data.len() > MAX_AVATAR_UPLOAD_BYTES {
        return Err(AppError::AvatarTooLarge);
    }
    let format = AvatarImageFormat::detect(path_hint, data).ok_or(AppError::InvalidInput)?;
    let img_format = to_image_format(format);
    let mut decoder = ImageReader::with_format(Cursor::new(data), img_format)
        .into_decoder()
        .map_err(|_| AppError::InvalidInput)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(AppError::InvalidInput);
    }
    if width > MAX_SOURCE_DECODE_DIMENSION || height > MAX_SOURCE_DECODE_DIMENSION {
        return Err(AppError::AvatarTooLarge);
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder).map_err(|_| AppError::InvalidInput)?;
    decoded.apply_orientation(orientation);
    Ok(LoadedCropImage::from_dynamic_image(decoded))
}

/// Crops `source` according to `viewport`, resizes it to `output_size × output_size`, and encodes
/// a PNG [`AvatarUploadInput`] ready for server upload.
///
/// # Errors
///
/// Returns [`AppError::Internal`] if PNG encoding fails, or propagates size validation errors from
/// [`AvatarUploadInput::from_bytes`].
pub fn export_cropped_avatar(
    source: &DynamicImage,
    viewport: &AvatarCropViewport,
    output_size: u32,
) -> Result<AvatarUploadInput, AppError> {
    let target_size = output_size.max(1);
    let rect = viewport.source_crop_rect();
    let oriented = apply_quarter_turns_ref(source, viewport.quarter_turns());
    let cropped = oriented.crop_imm(rect.x, rect.y, rect.size, rect.size);
    let resized = if cropped.width() == target_size && cropped.height() == target_size {
        cropped
    } else {
        cropped.resize_exact(target_size, target_size, FilterType::Lanczos3)
    };
    let mut encoded = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut encoded), ImageFormat::Png)
        .map_err(|err| AppError::Internal(err.to_string()))?;
    AvatarUploadInput::from_bytes(None, encoded)
}

// Maps `client_core`'s validated avatar format enum to the `image` crate's decoder format.
const fn to_image_format(format: AvatarImageFormat) -> ImageFormat {
    match format {
        AvatarImageFormat::Png => ImageFormat::Png,
        AvatarImageFormat::Jpeg => ImageFormat::Jpeg,
        AvatarImageFormat::Webp => ImageFormat::WebP,
        AvatarImageFormat::Gif => ImageFormat::Gif,
        AvatarImageFormat::Bmp => ImageFormat::Bmp,
    }
}

// Rotates `image` by `quarter_turns` (mod 4) clockwise, cloning when `quarter_turns == 0`.
fn apply_quarter_turns(image: &DynamicImage, quarter_turns: u8) -> DynamicImage {
    match quarter_turns % 4 {
        0 => image.clone(),
        1 => image.rotate90(),
        2 => image.rotate180(),
        _ => image.rotate270(),
    }
}

// Rotates `image` by `quarter_turns` (mod 4) clockwise, borrowing `image` directly when unrotated.
fn apply_quarter_turns_ref(
    image: &DynamicImage,
    quarter_turns: u8,
) -> std::borrow::Cow<'_, DynamicImage> {
    match quarter_turns % 4 {
        0 => std::borrow::Cow::Borrowed(image),
        1 => std::borrow::Cow::Owned(image.rotate90()),
        2 => std::borrow::Cow::Owned(image.rotate180()),
        _ => std::borrow::Cow::Owned(image.rotate270()),
    }
}

/// Interactive GPUI cropper body combining a draggable crop stage, zoom slider, rotate, and reset.
pub struct AvatarCropperView {
    loaded: LoadedCropImage,
    viewport: AvatarCropViewport,
    shape: AvatarCropShape,
    preview_render: Arc<RenderImage>,
    slider: Entity<SliderState>,
    drag_anchor: Option<Point<Pixels>>,
    exporting: bool,
    _slider_sub: Subscription,
}

impl AvatarCropperView {
    /// Initializes a new [`AvatarCropperView`] entity bound to `loaded`, `viewport_size`, and `shape`.
    pub fn new(
        loaded: LoadedCropImage,
        viewport_size: f32,
        shape: AvatarCropShape,
        cx: &mut Context<Self>,
    ) -> Self {
        let viewport =
            AvatarCropViewport::new(loaded.src_width(), loaded.src_height(), viewport_size);
        let preview_render = loaded.build_preview_render_image(0);
        let slider = cx.new(|_| {
            SliderState::new()
                .min(AVATAR_CROP_MIN_ZOOM)
                .max(AVATAR_CROP_MAX_ZOOM)
                .step(AVATAR_CROP_ZOOM_STEP)
                .default_value(AVATAR_CROP_MIN_ZOOM)
        });
        let slider_sub = cx.subscribe(&slider, |this, _, event: &SliderEvent, cx| {
            if let SliderEvent::Change(val) = event {
                this.viewport.set_zoom(val.end());
                cx.notify();
            }
        });
        Self {
            loaded,
            viewport,
            shape,
            preview_render,
            slider,
            drag_anchor: None,
            exporting: false,
            _slider_sub: slider_sub,
        }
    }

    /// Returns whether an asynchronous crop-and-encode task is currently running.
    pub const fn is_exporting(&self) -> bool {
        self.exporting
    }

    // Starts background cropping/encoding and invokes `on_confirm` once complete.
    fn start_export(
        &mut self,
        output_size: u32,
        on_confirm: CropConfirmCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.exporting {
            return;
        }
        let source = Arc::clone(self.loaded.source());
        let viewport = self.viewport;
        self.exporting = true;
        cx.notify();
        window.refresh();

        cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { export_cropped_avatar(&source, &viewport, output_size) })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| match result {
                Ok(input) => {
                    window.close_dialog(cx);
                    on_confirm(input, window, cx);
                }
                Err(err) => {
                    this.exporting = false;
                    cx.notify();
                    window.refresh();
                    window.push_notification(Notification::error(err.to_string()), cx);
                }
            });
        })
        .detach();
    }

    // Updates zoom level and keeps the `SliderState` synchronized without feedback loops.
    fn apply_zoom(&mut self, zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.viewport.set_zoom(zoom);
        let clamped = self.viewport.zoom();
        self.slider
            .update(cx, |state, cx| state.set_value(clamped, window, cx));
        cx.notify();
    }

    // Rotates the preview clockwise by 90 degrees and regenerates the BGRA preview texture.
    fn rotate_cw(&mut self, cx: &mut Context<Self>) {
        self.viewport.rotate_cw();
        self.preview_render = self
            .loaded
            .build_preview_render_image(self.viewport.quarter_turns());
        cx.notify();
    }

    // Resets zoom, pan, and rotation to the initial centered cover state.
    fn reset_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prev_turns = self.viewport.quarter_turns();
        self.viewport.reset();
        if prev_turns != 0 {
            self.preview_render = self.loaded.build_preview_render_image(0);
        }
        self.slider.update(cx, |state, cx| {
            state.set_value(AVATAR_CROP_MIN_ZOOM, window, cx);
        });
        cx.notify();
    }

    // Renders the interactive square stage with the draggable image and aperture cutout overlay.
    fn render_stage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let crop_size = self.viewport.viewport_size;
        let stage_inner = crop_size + AVATAR_CROP_STAGE_PADDING * 2.0;
        // Include 1px border on each side so the inner padding box stays exactly `stage_inner`.
        let stage_outer = stage_inner + 2.0;
        let (disp_w, disp_h) = self.viewport.display_size();
        let (img_left, img_top) = self.viewport.image_top_left();
        let left = AVATAR_CROP_STAGE_PADDING + img_left;
        let top = AVATAR_CROP_STAGE_PADDING + img_top;
        let is_dragging = self.drag_anchor.is_some();
        let scrim_color = gpui_kit::black().alpha(0.58);
        let ring_color = cx.theme().foreground.alpha(0.85);
        let preview_render = Arc::clone(&self.preview_render);
        let shape = self.shape;

        let stage = div()
            .id("avatar-crop-stage")
            .relative()
            .w(px(stage_outer))
            .h(px(stage_outer))
            .rounded_lg()
            .overflow_hidden()
            .bg(cx.theme().secondary)
            .border_1()
            .border_color(cx.theme().border)
            .when(is_dragging, |el| el.cursor_grabbing())
            .when(!is_dragging, |el| el.cursor_grab())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this.exporting {
                        return;
                    }
                    this.drag_anchor = Some(event.position);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.exporting {
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    if this.drag_anchor.take().is_some() {
                        cx.notify();
                    }
                    return;
                }
                if let Some(prev) = this.drag_anchor {
                    let dx = (event.position.x - prev.x).as_f32();
                    let dy = (event.position.y - prev.y).as_f32();
                    this.drag_anchor = Some(event.position);
                    this.viewport.pan_by(dx, dy);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.drag_anchor.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.drag_anchor.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                if this.exporting {
                    return;
                }
                let delta_y = match event.delta {
                    ScrollDelta::Lines(lines) => lines.y * 0.15,
                    ScrollDelta::Pixels(pixels) => pixels.y.as_f32() / 240.0,
                };
                if delta_y.abs() > f32::EPSILON {
                    let next = this.viewport.zoom() + delta_y;
                    this.apply_zoom(next, window, cx);
                }
            }))
            .child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .child(img(gpui_kit::ImageSource::Render(preview_render)).size_full()),
            )
            // Paint a dark scrim outside the crop aperture using a cutout path.
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let center = bounds.center();
                        let half = px(crop_size * 0.5);
                        let mut builder = PathBuilder::fill();
                        builder.move_to(point(bounds.left(), bounds.top()));
                        builder.line_to(point(bounds.right(), bounds.top()));
                        builder.line_to(point(bounds.right(), bounds.bottom()));
                        builder.line_to(point(bounds.left(), bounds.bottom()));
                        builder.close();

                        match shape {
                            AvatarCropShape::Circle => {
                                builder.move_to(point(center.x - half, center.y));
                                builder.arc_to(
                                    point(half, half),
                                    px(0.0),
                                    false,
                                    true,
                                    point(center.x + half, center.y),
                                );
                                builder.arc_to(
                                    point(half, half),
                                    px(0.0),
                                    false,
                                    true,
                                    point(center.x - half, center.y),
                                );
                                builder.close();
                            }
                            AvatarCropShape::Square => {
                                let aperture_left = center.x - half;
                                let aperture_right = center.x + half;
                                let aperture_top = center.y - half;
                                let aperture_bottom = center.y + half;
                                builder.move_to(point(aperture_left, aperture_top));
                                builder.line_to(point(aperture_left, aperture_bottom));
                                builder.line_to(point(aperture_right, aperture_bottom));
                                builder.line_to(point(aperture_right, aperture_top));
                                builder.close();
                            }
                        }

                        if let Ok(path) = builder.build() {
                            window.paint_path(path, scrim_color);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            // Crisp aperture outline frame centered inside the stage.
            .child(
                div()
                    .absolute()
                    .left(px(AVATAR_CROP_STAGE_PADDING))
                    .top(px(AVATAR_CROP_STAGE_PADDING))
                    .w(px(crop_size))
                    .h(px(crop_size))
                    .when(shape == AvatarCropShape::Circle, |el| el.rounded_full())
                    .border_2()
                    .border_color(ring_color),
            );

        h_flex().w_full().justify_center().child(stage)
    }

    // Renders zoom controls, 90-degree rotation, and reset buttons below the stage.
    fn render_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = self.exporting;
        let zoom = self.viewport.zoom();
        let is_default_state = (zoom - AVATAR_CROP_MIN_ZOOM).abs() < 0.001
            && self.viewport.pan() == (0.0, 0.0)
            && self.viewport.quarter_turns() == 0;

        let on_zoom_out = cx.listener(|this, _, window, cx| {
            this.apply_zoom(
                this.viewport.zoom() - AVATAR_CROP_BUTTON_ZOOM_DELTA,
                window,
                cx,
            );
        });
        let on_zoom_in = cx.listener(|this, _, window, cx| {
            this.apply_zoom(
                this.viewport.zoom() + AVATAR_CROP_BUTTON_ZOOM_DELTA,
                window,
                cx,
            );
        });
        let on_rotate = cx.listener(|this, _, _, cx| {
            this.rotate_cw(cx);
        });
        let on_reset = cx.listener(|this, _, window, cx| {
            this.reset_all(window, cx);
        });

        h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(
                hover_button("avatar-crop-zoom-out", HoverButtonKind::Ghost, move |btn| {
                    btn.small()
                        .icon(IconName::ZoomOut)
                        .tooltip(t!("app.avatar_cropper.zoom_out"))
                        .on_click(on_zoom_out)
                })
                .disabled(disabled || zoom <= AVATAR_CROP_MIN_ZOOM + 0.001),
            )
            .child(div().flex_1().child(Slider::new(&self.slider).horizontal()))
            .child(
                hover_button("avatar-crop-zoom-in", HoverButtonKind::Ghost, move |btn| {
                    btn.small()
                        .icon(IconName::ZoomIn)
                        .tooltip(t!("app.avatar_cropper.zoom_in"))
                        .on_click(on_zoom_in)
                })
                .disabled(disabled || zoom >= AVATAR_CROP_MAX_ZOOM - 0.001),
            )
            .child(
                hover_button("avatar-crop-rotate", HoverButtonKind::Outline, move |btn| {
                    btn.small()
                        .icon(IconName::RotateCw)
                        .tooltip(t!("app.avatar_cropper.rotate"))
                        .on_click(on_rotate)
                })
                .disabled(disabled),
            )
            .child(
                hover_button("avatar-crop-reset", HoverButtonKind::Outline, move |btn| {
                    btn.small()
                        .icon(IconName::RefreshCw)
                        .tooltip(t!("app.avatar_cropper.reset"))
                        .on_click(on_reset)
                })
                .disabled(disabled || is_default_state),
            )
    }
}

impl Render for AvatarCropperView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_4()
            .child(self.render_stage(cx))
            .child(self.render_controls(cx))
    }
}

/// Opens a modal dialog allowing the user to pan, zoom, and rotate `loaded` before confirming.
///
/// When confirmed, crops and encodes the avatar on a background thread, closes the dialog, and
/// invokes `on_confirm` with the resulting [`AvatarUploadInput`].
pub fn open_avatar_cropper_dialog(
    loaded: LoadedCropImage,
    options: AvatarCropperOptions,
    on_confirm: impl Fn(AvatarUploadInput, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let cropper =
        cx.new(|cx| AvatarCropperView::new(loaded, options.viewport_size, options.shape, cx));
    let on_confirm: CropConfirmCallback = Rc::new(on_confirm);
    let title = options.title;
    let confirm_label = options.confirm_label;
    let output_size = options.output_size;

    window.open_dialog(cx, move |dialog, _, cx| {
        let exporting = cropper.read(cx).is_exporting();
        let cropper_confirm = cropper.clone();
        let on_confirm = Rc::clone(&on_confirm);

        standard_dialog_loading(
            dialog.w(STANDARD_DIALOG_WIDTH),
            title.clone(),
            None,
            exporting,
            cropper.clone(),
        )
        .footer(standard_dialog_footer_loading(
            "avatar-crop-cancel",
            "avatar-crop-confirm",
            confirm_label.clone(),
            ButtonVariant::Primary,
            exporting,
            move |window, cx| {
                cropper_confirm.update(cx, |view, cx| {
                    view.start_export(output_size, Rc::clone(&on_confirm), window, cx);
                });
            },
        ))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn sample_rgba_image(width: u32, height: u32, fill: [u8; 4]) -> DynamicImage {
        let img = RgbaImage::from_pixel(width, height, Rgba(fill));
        DynamicImage::ImageRgba8(img)
    }

    #[test]
    fn viewport_centers_landscape_image_and_clamps_pan() {
        let mut vp = AvatarCropViewport::new(1200, 800, 248.0);
        assert_eq!(
            vp.source_crop_rect(),
            CropRect {
                x: 200,
                y: 0,
                size: 800
            }
        );

        // Panning past the left/right boundaries must clamp strictly to the image edges.
        vp.pan_by(500.0, 500.0);
        assert_eq!(
            vp.source_crop_rect(),
            CropRect {
                x: 0,
                y: 0,
                size: 800
            }
        );

        vp.pan_by(-1000.0, -1000.0);
        assert_eq!(
            vp.source_crop_rect(),
            CropRect {
                x: 400,
                y: 0,
                size: 800
            }
        );
    }

    #[test]
    fn viewport_zoom_keeps_center_anchored_and_reduces_crop_side() {
        let mut vp = AvatarCropViewport::new(1000, 1000, 200.0);
        vp.set_zoom(2.0);
        assert_eq!(
            vp.source_crop_rect(),
            CropRect {
                x: 250,
                y: 250,
                size: 500,
            }
        );

        // Pan to bottom-right quadrant while zoomed, then zoom out; pan must stay clamped.
        vp.pan_by(-100.0, -100.0);
        assert_eq!(
            vp.source_crop_rect(),
            CropRect {
                x: 500,
                y: 500,
                size: 500,
            }
        );
        vp.set_zoom(1.0);
        assert_eq!(
            vp.source_crop_rect(),
            CropRect {
                x: 0,
                y: 0,
                size: 1000,
            }
        );
    }

    #[test]
    fn viewport_rotate_cw_swaps_dimensions_and_rotates_pan() {
        let mut vp = AvatarCropViewport::new(1200, 800, 240.0);
        vp.pan_by(60.0, 0.0);
        vp.rotate_cw();
        assert_eq!(vp.oriented_dimensions(), (800, 1200));
        assert_eq!(vp.quarter_turns(), 1);
        assert_eq!(vp.pan(), (0.0, 60.0));

        vp.reset();
        assert_eq!(vp.oriented_dimensions(), (1200, 800));
        assert_eq!(vp.zoom(), AVATAR_CROP_MIN_ZOOM);
        assert_eq!(vp.pan(), (0.0, 0.0));
    }

    #[test]
    fn export_cropped_avatar_produces_square_png_matching_target_pixels() {
        // Left half red, right half blue on a 400x200 image.
        let mut img = RgbaImage::new(400, 200);
        for (x, _, px) in img.enumerate_pixels_mut() {
            *px = if x < 200 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 255, 255])
            };
        }
        let dyn_img = DynamicImage::ImageRgba8(img);
        let mut vp = AvatarCropViewport::new(400, 200, 200.0);
        // Pan fully to the left side of the image (`pan_x > 0` moves image right, revealing x = 0..200).
        vp.pan_by(200.0, 0.0);

        let uploaded = export_cropped_avatar(&dyn_img, &vp, 128).expect("export cropped png");
        assert_eq!(uploaded.content_type, "image/png");
        assert_eq!(uploaded.filename, "avatar.png");

        let decoded = image::load_from_memory(&uploaded.data).expect("decode exported png");
        assert_eq!(decoded.width(), 128);
        assert_eq!(decoded.height(), 128);
        assert_eq!(
            decoded.to_rgba8().get_pixel(64, 64),
            &Rgba([255, 0, 0, 255])
        );
    }

    #[test]
    fn load_crop_image_from_bytes_validates_and_normalizes() {
        let sample = sample_rgba_image(1600, 1200, [10, 20, 30, 255]);
        let mut png_bytes = Vec::new();
        sample
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .expect("encode sample png");

        let loaded = load_crop_image_from_bytes(None, &png_bytes).expect("load crop image");
        assert_eq!(loaded.src_width(), 1600);
        assert_eq!(loaded.src_height(), 1200);
        assert_eq!(loaded.preview.width(), 1024);
        assert_eq!(loaded.preview.height(), 768);

        assert!(matches!(
            load_crop_image_from_bytes(None, b""),
            Err(AppError::InvalidInput)
        ));
        assert!(matches!(
            load_crop_image_from_bytes(None, b"not-an-image"),
            Err(AppError::InvalidInput)
        ));
    }

    #[test]
    fn cropper_options_select_expected_shapes() {
        assert_eq!(
            AvatarCropperOptions::default().shape,
            AvatarCropShape::Circle
        );
        assert_eq!(
            AvatarCropperOptions::server_icon().shape,
            AvatarCropShape::Square
        );
    }
}
