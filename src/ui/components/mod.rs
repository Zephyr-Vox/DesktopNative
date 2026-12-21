//! Reusable presentation primitives built strictly on `gpui-kit` native tokens.
//!
//! Organized by responsibility into focused submodules (`buttons`, `badges`, `avatar`,
//! `avatar_cropper`, `labels`, `forms`, `skeletons`) and re-exported here for ergonomic imports
//! across views.

pub mod avatar;
pub mod avatar_cropper;
pub mod badges;
pub mod buttons;
pub mod forms;
mod games;
pub mod hotkey_input;
pub mod hover;
pub mod labels;
pub mod skeletons;

pub use avatar::{
    AvatarWithStatus, SpeakingCardSurface, SpeakingCardVisual, SpeakingRing, avatar_with_status,
    server_icon_view, server_monogram, speaking_card_surface, user_avatar,
};
pub use avatar_cropper::{
    AVATAR_CROP_MAX_ZOOM, AVATAR_CROP_MIN_ZOOM, AVATAR_CROP_OUTPUT_SIZE, AVATAR_CROP_VIEWPORT_SIZE,
    AvatarCropShape, AvatarCropViewport, AvatarCropperOptions, AvatarCropperView, CropRect,
    LoadedCropImage, export_cropped_avatar, load_crop_image_from_bytes, load_crop_image_from_path,
    open_avatar_cropper_dialog,
};
pub use badges::{
    VoiceMemberMuteIcons, accent_tag, auth_revoked_message, compact_role_tag, danger_tag,
    presence_color, presence_label, secondary_tag, server_transport_badge, status_dot, success_tag,
    voice_member_mute_icons, warning_tag,
};
pub use buttons::{
    IconLabel, hover_context_menu_button, hover_expand_button, hover_labeled_button,
    setting_dropdown_button, signal_status_content,
};
pub use forms::{
    BannerTone, inline_notice, render_server_card_preview, searchable_select, setting_divided_row,
    setting_field_row, setting_select_row, stacked_field, status_banner, visibility_toggle_group,
    volume_slider_header, volume_slider_header_with_action,
};
pub use games::{localized_game_name, localized_game_name_for_locale};
pub use hotkey_input::hotkey_setting_field;
pub use hover::{
    HoverButton, HoverButtonKind, HoverSurface, hover_button, hover_surface, lerp_oklab,
};
pub use labels::{
    ai_noise_suppression_label, ai_noise_suppression_short_label, audio_device_label,
    close_hide_action_label, desktop_quick_source_label, desktop_source_icon, desktop_source_label,
    format_activity_text, format_relative_expiry, localized_activity_name, localized_activity_type,
    localized_auth_mode, localized_feature_name, localized_permission_label,
    localized_server_card_error, noise_suppression_label, noise_suppression_short_label,
};
pub use skeletons::{render_list_skeleton, render_resource_error, render_workspace_skeleton};
