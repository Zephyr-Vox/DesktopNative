//! High-contrast semantic status tags, presence color/label helpers, and auth revocation copy.

use crate::ui::tokens::ui_rem;
use client_core::model::{AuthRevokedReason, PresenceStatus, ServerCard};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, ColorName, Icon, Sizable as _, h_flex, tag::Tag};
use gpui_kit::{
    App, Hsla, IntoElement, ParentElement as _, Rems, SharedString, Styled as _, div,
    prelude::FluentBuilder as _,
};
use rust_i18n::t;

/// Returns the semantic theme color for a [`PresenceStatus`].
pub fn presence_color(status: PresenceStatus, cx: &App) -> Hsla {
    match status {
        PresenceStatus::Online => cx.theme().success,
        PresenceStatus::Dnd => cx.theme().danger,
        PresenceStatus::Afk => cx.theme().warning,
        PresenceStatus::Invisible | PresenceStatus::Offline => cx.theme().muted_foreground,
    }
}

/// Returns the localized display label for a [`PresenceStatus`].
pub fn presence_label(status: PresenceStatus) -> SharedString {
    match status {
        PresenceStatus::Online => t!("app.status.online").into(),
        PresenceStatus::Dnd => t!("app.status.dnd").into(),
        PresenceStatus::Afk => t!("app.status.afk").into(),
        PresenceStatus::Invisible => t!("app.status.invisible").into(),
        PresenceStatus::Offline => t!("app.status.offline").into(),
    }
}

/// Returns the localized explanation for an [`AuthRevokedReason`].
pub fn auth_revoked_message(reason: AuthRevokedReason) -> SharedString {
    match reason {
        AuthRevokedReason::LoggedOut => t!("app.auth_revoked.logged_out").into(),
        AuthRevokedReason::RefreshReused => t!("app.auth_revoked.refresh_reused").into(),
        AuthRevokedReason::PasswordChanged => t!("app.auth_revoked.password_changed").into(),
        AuthRevokedReason::PasswordReset => t!("app.auth_revoked.password_reset").into(),
        AuthRevokedReason::Banned => t!("app.auth_revoked.banned").into(),
        AuthRevokedReason::AccountDeleted => t!("app.auth_revoked.account_deleted").into(),
        AuthRevokedReason::RemoteAccountUnavailable => {
            t!("app.auth_revoked.remote_account_unavailable").into()
        }
        AuthRevokedReason::MethodDisabled => t!("app.auth_revoked.method_disabled").into(),
        AuthRevokedReason::Unauthorized => t!("app.auth_revoked.unauthorized").into(),
        AuthRevokedReason::AuthRevoked => t!("app.auth_revoked.auth_revoked").into(),
    }
}

/// Renders the transport security badge for a [`ServerCard`] (`TLS` pinned, `HTTPS` WebPKI, or `Unencrypted`).
pub fn server_transport_badge(card: &ServerCard) -> Tag {
    if !card.tls {
        warning_tag(t!("app.server_menu.plaintext_badge"))
    } else if card.is_webpki_tls() {
        success_tag(t!("app.server_menu.tls_webpki"))
    } else {
        success_tag(t!("app.server_menu.tls_pinned"))
    }
}

/// Renders a circular status indicator dot.
pub fn status_dot(color: Hsla, diameter: Rems) -> impl IntoElement {
    div()
        .size(diameter)
        .rounded_full()
        .bg(color)
        .flex_shrink_0()
}

/// Renders a neutral secondary status pill at the unified `text_xs` (`12px`) badge scale.
pub fn secondary_tag(label: impl IntoElement) -> Tag {
    Tag::secondary().text_xs().px_2().py_0p5().child(label)
}

/// Renders a high-contrast warning status pill (`Amber` scale) readable in both Dark and Light themes.
///
/// Uses `gpui-kit`'s color-scale `Tag::color` surface (`scale(950)@50%` bg / `scale(300)` text in
/// Dark mode, `scale(50)` bg / `scale(600)` text in Light mode) instead of solid `Tag::warning()`
/// whose bright yellow fill has poor foreground contrast.
pub fn warning_tag(label: impl IntoElement) -> Tag {
    Tag::color(ColorName::Amber)
        .text_xs()
        .px_2()
        .py_0p5()
        .child(label)
}

/// Renders a high-contrast success status pill (`Green` scale) readable in both Dark and Light themes.
pub fn success_tag(label: impl IntoElement) -> Tag {
    Tag::color(ColorName::Green)
        .text_xs()
        .px_2()
        .py_0p5()
        .child(label)
}

/// Renders a high-contrast danger status pill (`Red` scale) readable in both Dark and Light themes.
pub fn danger_tag(label: impl IntoElement) -> Tag {
    Tag::color(ColorName::Red)
        .text_xs()
        .px_2()
        .py_0p5()
        .child(label)
}

/// Renders a high-contrast accent pill (`Blue` scale) for active stream and role highlights.
pub fn accent_tag(label: impl IntoElement) -> Tag {
    Tag::color(ColorName::Blue)
        .text_xs()
        .px_2()
        .py_0p5()
        .child(label)
}

/// Renders a compact inline role badge sized to sit right-aligned on a single-line user row.
pub fn compact_role_tag(role_key: &str, display_name: impl Into<SharedString>) -> Tag {
    let base = match role_key {
        "owner" => Tag::color(ColorName::Amber),
        "admin" | "moderator" => Tag::color(ColorName::Blue),
        _ => Tag::secondary(),
    };
    base.small().py(ui_rem(1.)).child(
        div()
            .max_w(ui_rem(96.))
            .truncate()
            .child(display_name.into()),
    )
}

/// Visual tone for a voice channel participant's microphone or speaker mute icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceMuteTone {
    /// Local client-side mute overriding a remote participant's audio (`danger` red).
    LocalMuted,
    /// Voluntary self-mute/deafen or server moderation mute (high-contrast `Amber`).
    RemoteOrServerMuted,
}

/// Resolved microphone and speaker mute icons for one voice channel participant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceMemberMuteIcons {
    /// Microphone muted indicator (`LocalMuted` red takes precedence over `RemoteOrServerMuted`).
    pub mic: Option<VoiceMuteTone>,
    /// Speaker deafened indicator (`RemoteOrServerMuted` when the member has deafened).
    pub speaker: Option<VoiceMuteTone>,
}

impl VoiceMemberMuteIcons {
    /// Resolves microphone and speaker mute indicators from member voice state and local overrides.
    ///
    /// Both `mic` and `speaker` may be active simultaneously (e.g. muted and deafened). When a
    /// remote participant is locally muted (`local_mic_muted`), the microphone icon is promoted to
    /// [`VoiceMuteTone::LocalMuted`] (red) with higher priority than voluntary self-mute or server
    /// moderation mute ([`VoiceMuteTone::RemoteOrServerMuted`]).
    pub const fn resolve(
        is_self: bool,
        member_muted: bool,
        member_deafened: bool,
        local_mic_muted: bool,
    ) -> Self {
        let mic = if !is_self && local_mic_muted {
            Some(VoiceMuteTone::LocalMuted)
        } else if member_muted {
            Some(VoiceMuteTone::RemoteOrServerMuted)
        } else {
            None
        };
        let speaker = if member_deafened {
            Some(VoiceMuteTone::RemoteOrServerMuted)
        } else {
            None
        };
        Self { mic, speaker }
    }
}

// Returns the high-contrast theme color for a `VoiceMuteTone` across Light and Dark modes.
fn voice_mute_tone_color(tone: VoiceMuteTone, cx: &App) -> Hsla {
    match tone {
        VoiceMuteTone::LocalMuted => cx.theme().danger,
        VoiceMuteTone::RemoteOrServerMuted => {
            if cx.theme().is_dark() {
                ColorName::Amber.scale(400)
            } else {
                ColorName::Amber.scale(600)
            }
        }
    }
}

/// Renders the compact `[MicOff] [VolumeOff]` status icon cluster for a voice channel participant.
///
/// Returns `None` when neither icon is active so callers do not insert empty spacing wrappers.
pub fn voice_member_mute_icons(icons: VoiceMemberMuteIcons, cx: &App) -> Option<impl IntoElement> {
    if icons.mic.is_none() && icons.speaker.is_none() {
        return None;
    }
    Some(
        h_flex()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .when_some(icons.mic, |row, tone| {
                row.child(
                    Icon::new(IconName::MicOff)
                        .xsmall()
                        .flex_shrink_0()
                        .text_color(voice_mute_tone_color(tone, cx)),
                )
            })
            .when_some(icons.speaker, |row, tone| {
                row.child(
                    Icon::new(IconName::VolumeOff)
                        .xsmall()
                        .flex_shrink_0()
                        .text_color(voice_mute_tone_color(tone, cx)),
                )
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::{VoiceMemberMuteIcons, VoiceMuteTone};

    #[test]
    fn self_muted_and_deafened_shows_both_amber_icons() {
        assert_eq!(
            VoiceMemberMuteIcons::resolve(true, true, true, true),
            VoiceMemberMuteIcons {
                mic: Some(VoiceMuteTone::RemoteOrServerMuted),
                speaker: Some(VoiceMuteTone::RemoteOrServerMuted),
            }
        );
    }

    #[test]
    fn remote_local_mute_takes_red_priority_over_self_or_server_mute() {
        assert_eq!(
            VoiceMemberMuteIcons::resolve(false, true, true, true),
            VoiceMemberMuteIcons {
                mic: Some(VoiceMuteTone::LocalMuted),
                speaker: Some(VoiceMuteTone::RemoteOrServerMuted),
            }
        );
        assert_eq!(
            VoiceMemberMuteIcons::resolve(false, false, false, true),
            VoiceMemberMuteIcons {
                mic: Some(VoiceMuteTone::LocalMuted),
                speaker: None,
            }
        );
    }

    #[test]
    fn remote_voluntary_or_server_mute_shows_amber_and_unmuted_shows_none() {
        assert_eq!(
            VoiceMemberMuteIcons::resolve(false, true, false, false),
            VoiceMemberMuteIcons {
                mic: Some(VoiceMuteTone::RemoteOrServerMuted),
                speaker: None,
            }
        );
        assert_eq!(
            VoiceMemberMuteIcons::resolve(false, false, false, false),
            VoiceMemberMuteIcons {
                mic: None,
                speaker: None,
            }
        );
    }
}
