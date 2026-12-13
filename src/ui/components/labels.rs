//! Localized display labels and semantic icons for audio devices, capture sources,
//! client-detected activities, and server metadata capabilities.

use crate::platform::TraySupport;
use client_core::model::{
    AudioDeviceEntry, AudioDeviceKind, DesktopAudioSourceEntry, DesktopAudioSourceKind,
    DesktopQuickSource,
};
use gpui_kit::SharedString;
use gpui_kit::assets::IconName;
use rust_i18n::t;

/// Returns the localized option label for the non-quit window close action (`HideToTray`),
/// adapting automatically when the active session uses taskbar-minimization fallback.
pub fn close_hide_action_label(tray_support: TraySupport) -> SharedString {
    match tray_support {
        TraySupport::NativeTray => t!("app.close_dialog.hide_to_tray").into(),
        TraySupport::MinimizeFallback => t!("app.close_dialog.minimize_to_taskbar").into(),
    }
}

/// Returns the localized display label for an enumerated audio input or output device.
pub fn audio_device_label(device: &AudioDeviceEntry) -> SharedString {
    match device.kind {
        AudioDeviceKind::SystemDefaultInput => t!("app.voice.device_default_mic").into(),
        AudioDeviceKind::SystemDefaultOutput => t!("app.voice.device_default_speakers").into(),
        AudioDeviceKind::Hardware => device.raw_name.clone().into(),
    }
}

/// Returns the localized display label for a selectable desktop audio capture source.
pub fn desktop_source_label(source: &DesktopAudioSourceEntry) -> SharedString {
    match source.kind {
        DesktopAudioSourceKind::SystemLoopback => t!("app.voice.system_audio").into(),
        DesktopAudioSourceKind::GameWindow => t!("app.voice.source_game_audio").into(),
        DesktopAudioSourceKind::Browser => t!("app.voice.source_browser_audio").into(),
        DesktopAudioSourceKind::MusicPlayer => t!("app.voice.source_music_player").into(),
        DesktopAudioSourceKind::ApplicationWindow => source.raw_name.clone().into(),
    }
}

/// Returns the display label for a user-configured quick-pick desktop software preset.
pub fn desktop_quick_source_label(preset: &DesktopQuickSource) -> SharedString {
    let custom = preset.label.trim();
    if !custom.is_empty() {
        return custom.to_owned().into();
    }
    let lower = preset.executable.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    match stem {
        "cloudmusic" => t!("app.voice.preset_cloudmusic").into(),
        "qqmusic" => t!("app.voice.preset_qqmusic").into(),
        "kugou" => t!("app.voice.preset_kugou").into(),
        "kwmusic" => t!("app.voice.preset_kwmusic").into(),
        "spotify" => t!("app.voice.preset_spotify").into(),
        "applemusic" => t!("app.voice.preset_applemusic").into(),
        "lx-music-desktop" => t!("app.voice.preset_lx_music").into(),
        "foobar2000" => t!("app.voice.preset_foobar2000").into(),
        "bilibili" => t!("app.voice.preset_bilibili").into(),
        "vlc" => t!("app.voice.preset_vlc").into(),
        "chrome" => t!("app.voice.preset_chrome").into(),
        "msedge" => t!("app.voice.preset_msedge").into(),
        "firefox" => t!("app.voice.preset_firefox").into(),
        _ => stem.to_owned().into(),
    }
}

/// Returns the semantic Lucide icon for a [`DesktopAudioSourceKind`].
pub fn desktop_source_icon(kind: DesktopAudioSourceKind) -> IconName {
    match kind {
        DesktopAudioSourceKind::SystemLoopback => IconName::Volume2,
        DesktopAudioSourceKind::GameWindow => IconName::Gamepad2,
        DesktopAudioSourceKind::Browser => IconName::Globe,
        DesktopAudioSourceKind::MusicPlayer => IconName::Music,
        DesktopAudioSourceKind::ApplicationWindow => IconName::AppWindow,
    }
}

fn localized_activity_type_for_locale(raw: &str, locale: &str) -> SharedString {
    match raw.trim().to_ascii_lowercase().as_str() {
        "playing" => t!("app.presence.activity_playing", locale = locale).into(),
        "listening" => t!("app.presence.activity_listening", locale = locale).into(),
        _ => raw.to_string().into(),
    }
}

/// Localizes standard client-detected presence activity verbs (`playing`, `listening`) while
/// preserving custom types verbatim.
pub fn localized_activity_type(raw: &str) -> SharedString {
    let locale = rust_i18n::locale();
    localized_activity_type_for_locale(raw, &locale)
}

fn localized_activity_name_for_locale<'a>(
    activity_type: &str,
    name: &'a str,
    locale: &str,
) -> std::borrow::Cow<'a, str> {
    if activity_type.trim().eq_ignore_ascii_case("playing") {
        super::games::localized_game_name_for_locale(name, locale)
    } else {
        std::borrow::Cow::Borrowed(name)
    }
}

/// Localizes an activity's display name for the active locale (currently applying catalog i18n
/// for `"playing"` game titles while keeping `"listening"` tracks verbatim).
pub fn localized_activity_name<'a>(
    activity_type: &str,
    name: &'a str,
) -> std::borrow::Cow<'a, str> {
    let locale = rust_i18n::locale();
    localized_activity_name_for_locale(activity_type, name, &locale)
}

fn format_activity_text_for_locale(
    activity_type: &str,
    name: &str,
    separator: &str,
    locale: &str,
) -> String {
    let trimmed_type = activity_type.trim();
    let display_name = localized_activity_name_for_locale(trimmed_type, name, locale);
    if trimmed_type.is_empty() {
        display_name.into_owned()
    } else {
        format!(
            "{}{separator}{display_name}",
            localized_activity_type_for_locale(trimmed_type, locale)
        )
    }
}

/// Formats an optional `activity_type` + `name` pair cleanly, localizing both `"playing"` verb
/// and known game titles and omitting `separator` if `activity_type` is empty.
pub fn format_activity_text(activity_type: &str, name: &str, separator: &str) -> String {
    let locale = rust_i18n::locale();
    format_activity_text_for_locale(activity_type, name, separator, &locale)
}

/// Localizes known server capability tokens advertised by `GET /api/v0/metadata`.
pub fn localized_feature_name(raw: &str) -> SharedString {
    match raw {
        "voice" => t!("app.server_settings.overview.feature_voice").into(),
        "temporary_channels" => {
            t!("app.server_settings.overview.feature_temporary_channels").into()
        }
        _ => raw.to_string().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_text_localizes_playing_games_without_touching_music_tracks() {
        assert_eq!(
            format_activity_text_for_locale("playing", "Grand Theft Auto V Enhanced", " ", "zh-CN"),
            "正在玩 侠盗猎车手 V 增强版"
        );
        assert_eq!(
            format_activity_text_for_locale("playing", "Grand Theft Auto V Enhanced", " ", "en"),
            "Playing Grand Theft Auto V Enhanced"
        );
        // Song titles matching a game name under `listening` must never be translated as a game.
        assert_eq!(
            format_activity_text_for_locale("listening", "Elden Ring", " · ", "zh-CN"),
            "正在收听 · Elden Ring"
        );
        assert_eq!(
            format_activity_text_for_locale("playing", "My Custom Game", " · ", "zh-CN"),
            "正在玩 · My Custom Game"
        );
    }
}
