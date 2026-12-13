//! High-contrast semantic status tags, presence color/label helpers, and auth revocation copy.

use client_core::model::{AuthRevokedReason, PresenceStatus};
use gpui_kit::component::{ActiveTheme as _, ColorName, tag::Tag};
use gpui_kit::{
    App, Hsla, IntoElement, ParentElement as _, Pixels, SharedString, Styled as _, div, px,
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
        AuthRevokedReason::Kicked => t!("app.auth_revoked.kicked").into(),
        AuthRevokedReason::Banned => t!("app.auth_revoked.banned").into(),
        AuthRevokedReason::AccountDeleted => t!("app.auth_revoked.account_deleted").into(),
        AuthRevokedReason::AuthRevoked => t!("app.auth_revoked.auth_revoked").into(),
    }
}

/// Renders a circular status indicator dot.
pub fn status_dot(color: Hsla, diameter: Pixels) -> impl IntoElement {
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
    base.text_size(px(10.))
        .line_height(px(14.))
        .px_1p5()
        .py(px(1.))
        .child(display_name.into())
}
