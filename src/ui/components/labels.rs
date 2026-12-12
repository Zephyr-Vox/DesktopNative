//! Localized display labels and semantic icons for audio devices, capture sources,
//! client-detected activities, and server metadata capabilities.

use crate::platform::TraySupport;
use client_core::model::{
    AudioDeviceEntry, AudioDeviceKind, DesktopAudioSourceEntry, DesktopAudioSourceKind,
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

/// Localizes standard client-detected presence activity verbs while preserving custom types verbatim.
pub fn localized_activity_type(raw: &str) -> SharedString {
    match raw.trim().to_ascii_lowercase().as_str() {
        "playing" => t!("app.presence.activity_playing").into(),
        "streaming" => t!("app.presence.activity_streaming").into(),
        "listening" => t!("app.presence.activity_listening").into(),
        "watching" => t!("app.presence.activity_watching").into(),
        _ => raw.to_string().into(),
    }
}

/// Formats an optional `activity_type` + `name` pair cleanly, omitting `separator` when the wire
/// protocol only supplies an activity name (such as Protocol v1 `PresenceActivity`).
pub fn format_activity_text(activity_type: &str, name: &str, separator: &str) -> String {
    let trimmed_type = activity_type.trim();
    if trimmed_type.is_empty() {
        name.to_owned()
    } else {
        format!("{}{separator}{name}", localized_activity_type(trimmed_type))
    }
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
