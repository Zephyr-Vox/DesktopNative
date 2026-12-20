//! Localized display labels and semantic icons for audio devices, capture sources,
//! client-detected activities, and server metadata capabilities.

use crate::platform::TraySupport;
use client_core::model::{
    AudioDeviceEntry, AudioDeviceKind, AuthMode, DesktopAudioSourceEntry, DesktopAudioSourceKind,
    DesktopQuickSource, LocalAiNoiseSuppressionMode, LocalNoiseSuppressionLevel, Permission,
    ServerCardError,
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

/// Returns the localized full display label for an AI noise suppression mode.
pub fn ai_noise_suppression_label(mode: LocalAiNoiseSuppressionMode) -> SharedString {
    match mode {
        LocalAiNoiseSuppressionMode::Off => t!("app.personal_settings.ai_ns_mode_off").into(),
        LocalAiNoiseSuppressionMode::Auto => t!("app.personal_settings.ai_ns_mode_auto").into(),
        LocalAiNoiseSuppressionMode::Fast => t!("app.personal_settings.ai_ns_mode_fast").into(),
        LocalAiNoiseSuppressionMode::Quality => {
            t!("app.personal_settings.ai_ns_mode_quality").into()
        }
    }
}

/// Returns the compact localized label for an AI noise suppression mode inside narrow flyouts.
pub fn ai_noise_suppression_short_label(mode: LocalAiNoiseSuppressionMode) -> SharedString {
    match mode {
        LocalAiNoiseSuppressionMode::Off => t!("app.personal_settings.ai_ns_mode_off_short").into(),
        LocalAiNoiseSuppressionMode::Auto => {
            t!("app.personal_settings.ai_ns_mode_auto_short").into()
        }
        LocalAiNoiseSuppressionMode::Fast => {
            t!("app.personal_settings.ai_ns_mode_fast_short").into()
        }
        LocalAiNoiseSuppressionMode::Quality => {
            t!("app.personal_settings.ai_ns_mode_quality_short").into()
        }
    }
}

/// Returns the localized full display label for a background noise suppression level.
pub fn noise_suppression_label(level: LocalNoiseSuppressionLevel) -> SharedString {
    match level {
        LocalNoiseSuppressionLevel::Off => t!("app.personal_settings.ns_level_off").into(),
        LocalNoiseSuppressionLevel::Low => t!("app.personal_settings.ns_level_low").into(),
        LocalNoiseSuppressionLevel::Moderate => {
            t!("app.personal_settings.ns_level_moderate").into()
        }
        LocalNoiseSuppressionLevel::High => t!("app.personal_settings.ns_level_high").into(),
        LocalNoiseSuppressionLevel::VeryHigh => {
            t!("app.personal_settings.ns_level_very_high").into()
        }
    }
}

/// Returns the compact localized label for a background noise suppression level inside narrow flyouts.
pub fn noise_suppression_short_label(level: LocalNoiseSuppressionLevel) -> SharedString {
    match level {
        LocalNoiseSuppressionLevel::Off => t!("app.personal_settings.ns_level_off_short").into(),
        LocalNoiseSuppressionLevel::Low => t!("app.personal_settings.ns_level_low_short").into(),
        LocalNoiseSuppressionLevel::Moderate => {
            t!("app.personal_settings.ns_level_moderate_short").into()
        }
        LocalNoiseSuppressionLevel::High => t!("app.personal_settings.ns_level_high_short").into(),
        LocalNoiseSuppressionLevel::VeryHigh => {
            t!("app.personal_settings.ns_level_very_high_short").into()
        }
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

/// Localizes known server capability tokens advertised by `GET /api/v2/metadata`.
pub fn localized_feature_name(raw: &str) -> SharedString {
    match raw {
        "voice" => t!("app.server_settings.overview.feature_voice").into(),
        "temporary_channels" => {
            t!("app.server_settings.overview.feature_temporary_channels").into()
        }
        "zephyrpass" => t!("app.server_settings.overview.feature_zephyrpass").into(),
        _ => raw.to_string().into(),
    }
}

/// Localizes a server's [`AuthMode`] policy for display in Server Overview.
pub fn localized_auth_mode(mode: AuthMode) -> SharedString {
    match mode {
        AuthMode::LocalOnly => t!("app.server_settings.overview.auth_mode_local_only").into(),
        AuthMode::Hybrid => t!("app.server_settings.overview.auth_mode_hybrid").into(),
        AuthMode::ZephyrPassOnly => {
            t!("app.server_settings.overview.auth_mode_zephyrpass_only").into()
        }
    }
}

/// Localizes [`ServerCardError`] validation failures for Add/Edit Server previews.
pub fn localized_server_card_error(err: &ServerCardError) -> SharedString {
    match err {
        ServerCardError::InvalidScheme => t!("app.onboarding.card_err_scheme").into(),
        ServerCardError::InvalidAuthority => t!("app.onboarding.card_err_authority").into(),
        ServerCardError::InvalidBasePath => t!("app.onboarding.card_err_base_path").into(),
        ServerCardError::UnsupportedVersion => t!("app.onboarding.card_err_version").into(),
        ServerCardError::InvalidFingerprint => t!("app.onboarding.card_err_fingerprint").into(),
        ServerCardError::UnexpectedFingerprint => t!("app.onboarding.card_err_fp_plaintext").into(),
        ServerCardError::InvalidServerId => t!("app.onboarding.card_err_server_id").into(),
        ServerCardError::MalformedQuery => t!("app.onboarding.card_err_query").into(),
    }
}

/// Localizes every RBAC [`Permission`] enum variant so permission matrices never expose raw keys.
pub fn localized_permission_label(perm: Permission) -> SharedString {
    match perm {
        Permission::Wildcard => "*".into(),
        Permission::ServerManage => t!("app.server_settings.rbac.perm_server_manage").into(),
        Permission::ServerMetrics => t!("app.server_settings.rbac.perm_server_metrics").into(),
        Permission::RoleManage => t!("app.server_settings.rbac.perm_role_manage").into(),
        Permission::UserRead => t!("app.server_settings.rbac.perm_user_read").into(),
        Permission::UserUpdate => t!("app.server_settings.rbac.perm_user_update").into(),
        Permission::UserDelete => t!("app.server_settings.rbac.perm_user_delete").into(),
        Permission::InviteManage => t!("app.server_settings.rbac.perm_invite_manage").into(),
        Permission::GroupCreate => t!("app.server_settings.rbac.perm_group_create").into(),
        Permission::GroupManage => t!("app.server_settings.rbac.perm_group_manage").into(),
        Permission::ChannelCreate => t!("app.server_settings.rbac.perm_channel_create").into(),
        Permission::ChannelCreateTemporary => {
            t!("app.server_settings.rbac.perm_channel_create_temporary").into()
        }
        Permission::ChannelManage => t!("app.server_settings.rbac.perm_channel_manage").into(),
        Permission::ChannelInvite => t!("app.server_settings.rbac.perm_channel_invite").into(),
        Permission::ChannelAnnounce => t!("app.server_settings.rbac.perm_channel_announce").into(),
        Permission::MemberMute => t!("app.server_settings.rbac.perm_member_mute").into(),
        Permission::MemberKick => t!("app.server_settings.rbac.perm_member_kick").into(),
    }
}

/// Formats an optional Unix-millisecond expiration timestamp as a concise localized remaining
/// duration label (`Permanent` / `<1m` / `Xm` / `Xh`).
pub fn format_relative_expiry(
    expires_at_ms: Option<i64>,
    permanent_label: SharedString,
) -> SharedString {
    let Some(expires_ms) = expires_at_ms else {
        return permanent_label;
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let remaining_ms = expires_ms.saturating_sub(now_ms);
    if remaining_ms < 60_000 {
        t!("app.voice.self_muted_expires_soon").into()
    } else if remaining_ms < 3_600_000 {
        let mins = (remaining_ms + 59_999) / 60_000;
        t!("app.voice.self_muted_expires_mins", mins = mins).into()
    } else {
        let hours = (remaining_ms + 3_599_999) / 3_600_000;
        t!("app.voice.self_muted_expires_hours", hours = hours).into()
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
