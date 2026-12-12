//! Shared UI presentation helpers built strictly on `gpui-kit` native tokens.

use crate::app::{AppStore, MemberContextMenu, PendingOp, with_store};
use crate::model::{
    AudioDeviceEntry, AudioDeviceKind, AuthRevokedReason, CongestionLevel, DesktopAudioSourceEntry,
    DesktopAudioSourceKind, Permission, PresenceStatus, ScopeRef, ServerSnapshot, SnowflakeId,
};
use crate::ui::dialogs::{
    open_assign_role_dialog, open_confirm_dialog, open_member_mute_dialog,
    open_rename_member_dialog,
};
use crate::ui::tokens::{
    CHANNEL_SIDEBAR_WIDTH, HEADER_HEIGHT, MEMBER_SIDEBAR_WIDTH, POPOVER_WIDTH, SELF_BAR_HEIGHT,
    panel_card, tabular_numerals,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, ColorName, Disableable as _, Icon, Sizable, Size, StyledExt as _,
    ThemeStyled as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    skeleton::Skeleton,
    slider::{Slider, SliderEvent, SliderState},
    tag::Tag,
    theme::oklch,
    v_flex,
};
use gpui_kit::{
    Anchor, App, AppContext as _, ElementId, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, RenderOnce, SharedString, Styled as _,
    Subscription, Window, anchored, deferred, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;
use std::hash::{Hash as _, Hasher as _};

// Returns the standardized horizontal gap between icon and text for a given component size.
fn icon_label_gap(size: Size) -> Pixels {
    match size {
        Size::XSmall => px(4.),
        Size::Small | Size::Medium => px(6.),
        Size::Large | Size::Size(_) => px(8.),
    }
}

// Returns an even-pixel line height that fits MiSans's full ascent + descent (`~1.33x`
// font size) so `.truncate()` (`overflow_hidden`) never clips Latin descenders (`g`, `y`,
// `p`) while still avoiding half-pixel taffy rounding drift inside 20/24/32px buttons.
fn icon_label_line_height(size: Size) -> Pixels {
    match size {
        Size::XSmall => px(16.),
        Size::Small | Size::Medium => px(20.),
        Size::Large => px(24.),
        Size::Size(px_size) => px_size * 1.35,
    }
}

/// Unified horizontal `Icon + Label` primitive that standardizes icon-to-text spacing,
/// text truncation, and optical vertical alignment across buttons, headers, banners,
/// and list rows.
#[derive(IntoElement)]
pub struct IconLabel {
    icon: IconName,
    label: SharedString,
    size: Size,
    icon_color: Option<Hsla>,
    text_color: Option<Hsla>,
    font_weight: Option<FontWeight>,
    truncate: bool,
    fill_width: bool,
}

impl IconLabel {
    /// Creates a new [`IconLabel`] defaulting to [`Size::Small`] with truncation enabled.
    pub fn new(icon: IconName, label: impl Into<SharedString>) -> Self {
        Self {
            icon,
            label: label.into(),
            size: Size::Small,
            icon_color: None,
            text_color: None,
            font_weight: None,
            truncate: true,
            fill_width: false,
        }
    }

    /// Overrides the icon foreground color while allowing text to keep its own color.
    pub fn icon_color(mut self, color: Hsla) -> Self {
        self.icon_color = Some(color);
        self
    }

    /// Overrides the label text color.
    pub fn text_color(mut self, color: Hsla) -> Self {
        self.text_color = Some(color);
        self
    }

    /// Overrides both the icon and label color with a single semantic tone.
    pub fn color(mut self, color: Hsla) -> Self {
        self.icon_color = Some(color);
        self.text_color = Some(color);
        self
    }

    /// Sets the label weight to semi-bold (`600`).
    pub fn font_semibold(mut self) -> Self {
        self.font_weight = Some(FontWeight::SEMIBOLD);
        self
    }

    /// Sets the label weight to medium (`500`).
    pub fn font_medium(mut self) -> Self {
        self.font_weight = Some(FontWeight::MEDIUM);
        self
    }

    /// Disables ellipsis truncation so the full label always stays visible.
    pub fn no_truncate(mut self) -> Self {
        self.truncate = false;
        self
    }

    /// Expands the container to full width so icon and label left-align inside wider slots.
    pub fn full_width(mut self) -> Self {
        self.fill_width = true;
        self
    }
}

impl Sizable for IconLabel {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for IconLabel {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let gap = icon_label_gap(self.size);

        let icon = Icon::new(self.icon)
            .with_size(self.size)
            .flex_shrink_0()
            .when_some(self.icon_color, |this, color| this.text_color(color));

        let label = div()
            .min_w_0()
            .line_height(icon_label_line_height(self.size))
            .map(|this| match self.size {
                Size::XSmall => this.text_xs(),
                Size::Small | Size::Medium => this.text_sm(),
                Size::Large => this.text_lg(),
                Size::Size(px_size) => this.text_size(px_size),
            })
            .when_some(self.font_weight, |this, weight| this.font_weight(weight))
            .when_some(self.text_color, |this, color| this.text_color(color))
            .when(self.truncate, |this| this.truncate())
            .child(self.label);

        h_flex()
            .items_center()
            .min_w_0()
            .when(self.fill_width, |this| this.w_full())
            .gap(gap)
            .child(icon)
            .child(label)
    }
}

/// Creates a native `gpui-kit` [`Button`] rendered through a caller-configured [`IconLabel`],
/// preserving all native button variants, hover/active states, and accessibility labels.
pub fn icon_label_button(id: impl Into<ElementId>, content: IconLabel) -> Button {
    let size = content.size;
    let accessible = content.label.clone();
    Button::new(id)
        .with_size(size)
        .accessibility_label(accessible)
        .child(content)
}

/// Creates a native `gpui-kit` [`Button`] with a standardized [`IconLabel`] at `size`.
pub fn labeled_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    size: Size,
) -> Button {
    icon_label_button(id, IconLabel::new(icon, label).with_size(size))
}

/// Creates a [`labeled_button`] that cleanly swaps its leading icon for `gpui-kit`'s native
/// rotating [`Button::loading`] spinner when `loading` is `true`, avoiding duplicate icons.
pub fn labeled_button_loading(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    size: Size,
    loading: bool,
) -> Button {
    if !loading {
        return labeled_button(id, icon, label, size);
    }
    let label = label.into();
    Button::new(id)
        .with_size(size)
        .loading(true)
        .accessibility_label(label.clone())
        .child(
            div()
                .min_w_0()
                .line_height(icon_label_line_height(size))
                .map(|this| match size {
                    Size::XSmall => this.text_xs(),
                    Size::Small | Size::Medium => this.text_sm(),
                    Size::Large => this.text_lg(),
                    Size::Size(px_size) => this.text_size(px_size),
                })
                .truncate()
                .child(label),
        )
}

/// Creates a full-width, left-aligned native `gpui-kit` [`Button`] with a standardized
/// [`IconLabel`] for dropdown menus and sidebar navigation items.
pub fn labeled_menu_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    size: Size,
) -> Button {
    icon_label_button(id, IconLabel::new(icon, label).with_size(size).full_width()).w_full()
}

/// Creates a roomy (`32px` tall) full-width dropdown/context-menu [`Button`] pairing a
/// `14px` icon with crisp `text_xs` (`12px`) text and `8px` spacing.
pub fn context_menu_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
) -> Button {
    context_menu_button_loading(id, icon, label, false)
}

/// Creates a [`context_menu_button`] that swaps its leading icon for a native loading spinner
/// while `loading` is `true`.
pub fn context_menu_button_loading(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    loading: bool,
) -> Button {
    let label = label.into();
    if loading {
        return Button::new(id)
            .w_full()
            .h_8()
            .px_2p5()
            .justify_start()
            .small()
            .loading(true)
            .accessibility_label(label.clone())
            .child(
                div()
                    .min_w_0()
                    .line_height(px(16.))
                    .text_xs()
                    .truncate()
                    .child(label),
            );
    }
    Button::new(id)
        .w_full()
        .h_8()
        .px_2p5()
        .accessibility_label(label.clone())
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(Icon::new(icon).small().flex_shrink_0())
                .child(
                    div()
                        .min_w_0()
                        .line_height(px(16.))
                        .text_xs()
                        .truncate()
                        .child(label),
                ),
        )
}

/// Creates a native `gpui-kit` [`Button`] showing a balanced 5-bar signal strength icon
/// paired with a latency/status label.
///
/// Lucide's partial `signal-high` and `signal-low` glyphs omit taller bars on the top and
/// right, leaving the visible bars bottom-left-shifted inside their `24x24` viewBox. This
/// helper always frames the icon using the full 5-bar `signal` silhouette (`y = 4..20`,
/// `x = 2..22`), layering active warning bars over a dimmed track when overloaded so the
/// icon stays geometrically centered with adjacent text at every size.
pub fn signal_status_button(
    id: impl Into<ElementId>,
    congestion: CongestionLevel,
    label: impl Into<SharedString>,
    size: Size,
    cx: &App,
) -> Button {
    let label = label.into();
    let overloaded = congestion == CongestionLevel::Overloaded;

    let meter = div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .map(|this| match size {
            Size::Size(px_size) => this.size(px_size),
            Size::XSmall => this.size_3(),
            Size::Small => this.size_3p5(),
            Size::Medium => this.size_4(),
            Size::Large => this.size_6(),
        })
        .map(|this| {
            if overloaded {
                this.child(
                    Icon::new(IconName::Signal)
                        .with_size(size)
                        .text_color(cx.theme().muted_foreground.opacity(0.32)),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::SignalLow)
                                .with_size(size)
                                .text_color(cx.theme().warning),
                        ),
                )
            } else {
                this.child(
                    Icon::new(IconName::Signal)
                        .with_size(size)
                        .text_color(cx.theme().success),
                )
            }
        });

    let text = div()
        .min_w_0()
        .line_height(icon_label_line_height(size))
        .font_features(tabular_numerals())
        .map(|this| match size {
            Size::XSmall => this.text_xs(),
            Size::Small | Size::Medium => this.text_sm(),
            Size::Large => this.text_lg(),
            Size::Size(px_size) => this.text_size(px_size),
        })
        .truncate()
        .child(label.clone());

    Button::new(id)
        .with_size(size)
        .accessibility_label(label)
        .child(
            h_flex()
                .items_center()
                .min_w_0()
                .gap(icon_label_gap(size))
                .child(meter)
                .child(text),
        )
}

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

// Extracts up to two uppercase initials from a display name for fallback avatars.
fn avatar_initials(name: &str) -> SharedString {
    let mut initials: String = name
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect();
    if initials.chars().count() < 2 {
        initials = name.chars().take(2).collect();
    }
    initials.to_uppercase().into()
}

// Resolves deterministic OkLCH surface, foreground, and border colors matching `gpui-kit`'s
// 12-hue WCAG-AA identity ring for a given initials string.
fn avatar_identity_colors(initials: &str, cx: &App) -> (Hsla, Hsla, Hsla) {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    initials.hash(&mut hasher);
    let hue = (hasher.finish() % 12) as f32 * 30.0;
    if cx.theme().is_dark() {
        (
            oklch(0.30, 0.05, hue),
            oklch(0.82, 0.11, hue),
            oklch(0.36, 0.06, hue),
        )
    } else {
        (
            oklch(0.97, 0.032, hue),
            oklch(0.50, 0.145, hue),
            oklch(0.89, 0.05, hue),
        )
    }
}

/// Renders a circular monogram avatar with exact floating-point text centering and balanced
/// proportions across all desktop sizes.
///
/// Uses `w_full().text_center()` with an explicit inner-diameter line height instead of
/// shrink-to-fit flexbox centering so initials never drift leftward from integer box rounding
/// or clip inside compact (`20px`) channel-tree circles.
pub fn user_avatar(name: &str, size: Size, cx: &App) -> impl IntoElement {
    let (diameter, font_size) = match size {
        Size::XSmall => (px(20.), px(9.)),
        Size::Small => (px(28.), px(11.)),
        Size::Medium => (px(48.), px(16.)),
        Size::Large => (px(64.), px(22.)),
        Size::Size(d) => (d, (d * 0.375).max(px(9.))),
    };
    let inner_diameter = (diameter - px(2.)).max(px(1.));
    let initials = avatar_initials(name);
    let (bg, fg, border) = avatar_identity_colors(&initials, cx);

    div()
        .size(diameter)
        .flex_shrink_0()
        .rounded_full()
        .overflow_hidden()
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w_full()
                .text_center()
                .whitespace_nowrap()
                .text_size(font_size)
                .line_height(inner_diameter)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(initials),
        )
}

/// Renders an avatar with a speaking highlight ring (for voice slots) or an optional
/// corner presence dot (for self-profile and member-directory rows).
pub fn avatar_with_status(
    name: &str,
    size: Size,
    status: Option<PresenceStatus>,
    speaking: bool,
    cx: &App,
) -> impl IntoElement {
    let has_voice_ring = status.is_none();
    let ring_pad = match size {
        Size::XSmall => px(1.),
        Size::Size(d) if d <= px(22.) => px(1.),
        _ => px(2.),
    };
    let ring_color = if speaking {
        cx.theme().success
    } else {
        cx.theme().transparent
    };

    div()
        .relative()
        .flex_shrink_0()
        .when(has_voice_ring, |this| {
            this.p(ring_pad)
                .rounded_full()
                .border_2()
                .border_color(ring_color)
        })
        .child(user_avatar(name, size, cx))
        .when_some(status, |this, st| {
            this.child(
                div()
                    .absolute()
                    .bottom(px(-1.))
                    .right(px(-1.))
                    .size(px(10.))
                    .rounded_full()
                    .bg(presence_color(st, cx))
                    .border_2()
                    .border_color(cx.theme().sidebar),
            )
        })
}

// Persistent per-popover slider states and change subscriptions for a peer's local audio mix.
struct PeerAudioSliders {
    mic: Entity<SliderState>,
    desktop: Entity<SliderState>,
    _subscriptions: Vec<Subscription>,
}

/// Renders a compact local audio mix panel (mic slider, desktop slider, local mute) for a peer.
///
/// Callers embedding this panel beneath profile header content should add their own top divider;
/// standalone mix popovers render flush without a leading separator.
pub fn render_local_user_audio_controls(
    id_prefix: &'static str,
    user_id: SnowflakeId,
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let mix = store.read(cx).user_audio(user_id);
    let sliders = window.use_keyed_state((id_prefix, user_id.raw() as u64), cx, |_, cx| {
        let mic = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(200.0)
                .step(1.0)
                .default_value(mix.mic_volume)
        });
        let desktop = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(200.0)
                .step(1.0)
                .default_value(mix.desktop_volume)
        });
        let mic_sub = cx.subscribe(&mic, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let volume = val.end();
                    with_store(&store, cx, |s, cx| {
                        s.update_user_audio(user_id, |a| a.mic_volume = volume, cx);
                    });
                }
            }
        });
        let desktop_sub = cx.subscribe(&desktop, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let volume = val.end();
                    with_store(&store, cx, |s, cx| {
                        s.update_user_audio(user_id, |a| a.desktop_volume = volume, cx);
                    });
                }
            }
        });
        PeerAudioSliders {
            mic,
            desktop,
            _subscriptions: vec![mic_sub, desktop_sub],
        }
    });

    let (mic_slider, desktop_slider) = {
        let state = sliders.read(cx);
        (state.mic.clone(), state.desktop.clone())
    };
    if (mic_slider.read(cx).value().end() - mix.mic_volume).abs() > 0.5 {
        mic_slider.update(cx, |s, cx| s.set_value(mix.mic_volume, window, cx));
    }
    if (desktop_slider.read(cx).value().end() - mix.desktop_volume).abs() > 0.5 {
        desktop_slider.update(cx, |s, cx| s.set_value(mix.desktop_volume, window, cx));
    }

    let mic_pct = format!("{}%", mix.mic_volume.round() as i32);
    let desk_pct = format!("{}%", mix.desktop_volume.round() as i32);

    v_flex()
        .gap_3()
        .child(
            v_flex()
                .gap_1p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .line_height(px(16.))
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("app.voice.local_mic_volume")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .line_height(px(16.))
                                .font_features(tabular_numerals())
                                .text_color(cx.theme().muted_foreground)
                                .child(mic_pct),
                        ),
                )
                .child(Slider::new(&mic_slider).horizontal()),
        )
        .child(
            v_flex()
                .gap_1p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .line_height(px(16.))
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("app.voice.local_desktop_volume")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .line_height(px(16.))
                                .font_features(tabular_numerals())
                                .text_color(cx.theme().muted_foreground)
                                .child(desk_pct),
                        ),
                )
                .child(Slider::new(&desktop_slider).horizontal()),
        )
        .child(
            Button::new((id_prefix, user_id.raw() as u64 * 10 + 5))
                .w_full()
                .h_8()
                .px_2p5()
                .accessibility_label(if mix.locally_muted {
                    t!("app.voice.local_unmute_user")
                } else {
                    t!("app.voice.local_mute_user")
                })
                .map(|btn| {
                    if mix.locally_muted {
                        btn.danger()
                    } else {
                        btn.outline()
                    }
                })
                .child(
                    h_flex()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(
                            Icon::new(if mix.locally_muted {
                                IconName::VolumeX
                            } else {
                                IconName::Volume2
                            })
                            .small()
                            .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .line_height(px(16.))
                                .text_xs()
                                .child(if mix.locally_muted {
                                    t!("app.voice.local_unmute_user")
                                } else {
                                    t!("app.voice.local_mute_user")
                                }),
                        ),
                )
                .on_click({
                    let store = store.clone();
                    move |_, _, cx| {
                        with_store(&store, cx, |s, cx| {
                            s.update_user_audio(
                                user_id,
                                |a| a.locally_muted = !a.locally_muted,
                                cx,
                            );
                        });
                    }
                }),
        )
}

/// Renders the cursor-anchored right-click context popover for a member triggered from the
/// channel tree, voice participant card grid, or right member directory.
///
/// Positioned at the exact right-click mouse coordinates via `anchored().position(...)` with
/// window-edge clamping so the popover never clips off-screen, and dismissed on outside clicks,
/// `Escape`, or server/overlay transitions.
pub fn render_member_context_menu(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    menu: MemberContextMenu,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let uid = menu.user_id;
    let is_self = uid == snap.self_state.id;
    let user = snap.user_by_id(uid);
    let nick = if is_self {
        snap.self_state.nickname.clone()
    } else {
        user.map(|u| u.nickname.clone())
            .unwrap_or_else(|| uid.to_string())
    };
    let presence = if is_self {
        &snap.self_state.presence
    } else if let Some(u) = user {
        &u.presence
    } else {
        &snap.self_state.presence
    };
    let status = presence.status;
    let act_text = presence
        .activity
        .as_ref()
        .map(|a| format!("{} · {}", localized_activity_type(&a.activity_type), a.name));

    let voice_channel = snap.user_voice_channel(uid);
    let local_voice_ch = snap.local_voice_channel_id();
    let same_local_voice = voice_channel.is_some_and(|ch| local_voice_ch == Some(ch.id));
    let local_audio = store.read(cx).local_audio().clone();
    let speaking = same_local_voice
        && (snap.speaking_users.contains(&uid) || (is_self && !local_audio.is_mic_muted()));
    let voice_ch_info = voice_channel.map(|ch| (ch.id, ch.name.clone()));

    let show_audio_controls = if menu.show_directory_details {
        !is_self && same_local_voice
    } else {
        !is_self
    };

    let audio_controls = if show_audio_controls {
        Some(render_local_user_audio_controls(
            "ctx-member-mix",
            uid,
            store,
            window,
            cx,
        ))
    } else {
        None
    };

    let target_detail = if !is_self && snap.has_server_perm(Permission::UserRead) {
        store.read(cx).cached_user_detail(uid).cloned()
    } else {
        None
    };
    let member_busy = store.read(cx).is_pending(&PendingOp::MemberAction(uid));
    let target_is_owner = target_detail
        .as_ref()
        .is_some_and(|u| u.roles.iter().any(|r| r == "owner"));
    let target_is_banned = target_detail.as_ref().is_some_and(|u| u.banned);

    let can_rename_member = !is_self && snap.has_server_perm(Permission::UserUpdate);
    let can_assign_role =
        !is_self && !target_is_owner && snap.has_server_perm(Permission::RoleManage);
    let can_mute_member =
        !is_self && !target_is_owner && snap.has_server_perm(Permission::MemberMute);
    let can_kick_member =
        !is_self && !target_is_owner && snap.has_server_perm(Permission::UserKick);
    let can_ban_member =
        !is_self && !target_is_owner && snap.has_server_perm(Permission::UserUpdate);

    let has_mgmt_actions = can_rename_member || can_assign_role || can_mute_member;
    let has_enforce_actions = can_kick_member || can_ban_member;

    let default_scope = if !menu.show_directory_details {
        voice_ch_info
            .as_ref()
            .map(|(ch_id, _)| ScopeRef::channel(*ch_id))
            .unwrap_or_else(ScopeRef::server)
    } else {
        ScopeRef::server()
    };
    let nick_for_rename = nick.clone();
    let nick_for_role = nick.clone();
    let nick_for_mute = nick.clone();
    let nick_for_ban = nick.clone();

    let store_out = store.clone();
    let store_jump = store.clone();
    let store_rename = store.clone();
    let store_role = store.clone();
    let store_mute = store.clone();
    let store_kick = store.clone();
    let store_ban = store.clone();

    deferred(
        anchored()
            .position(menu.position)
            .anchor(Anchor::TopLeft)
            .snap_to_window_with_margin(px(8.))
            .child(
                v_flex()
                    .id("member-context-menu")
                    .w(POPOVER_WIDTH)
                    .popover_style(cx)
                    .p_3()
                    .gap_2p5()
                    .occlude()
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down_out(move |event, _, cx| {
                        // Guard against same-event dismissal when right-clicking a different
                        // member row already opened a replacement menu at `event.position`.
                        if event.button == MouseButton::Right
                            && store_out
                                .read(cx)
                                .member_menu()
                                .is_some_and(|active| active.position == event.position)
                        {
                            return;
                        }
                        with_store(&store_out, cx, |s, cx| s.close_member_menu(cx));
                    })
                    .child(if menu.show_directory_details {
                        h_flex()
                            .items_center()
                            .gap_2p5()
                            .child(avatar_with_status(
                                &nick,
                                Size::Size(px(36.)),
                                Some(status),
                                false,
                                cx,
                            ))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .line_height(px(20.))
                                            .truncate()
                                            .text_sm()
                                            .font_semibold()
                                            .child(nick),
                                    )
                                    .child(
                                        div()
                                            .line_height(px(16.))
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(presence_label(status)),
                                    ),
                            )
                            .into_any_element()
                    } else {
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(avatar_with_status(&nick, Size::Small, None, speaking, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .line_height(px(20.))
                                    .truncate()
                                    .text_sm()
                                    .font_semibold()
                                    .child(nick),
                            )
                            .into_any_element()
                    })
                    .when(menu.show_directory_details, |card| {
                        card.when_some(act_text, |card, text| {
                            card.child(
                                div()
                                    .line_height(px(16.))
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(text),
                            )
                        })
                        .when_some(
                            voice_ch_info,
                            |card, (ch_id, ch_name)| {
                                card.child(
                                    v_flex()
                                        .gap_1p5()
                                        .pt_2p5()
                                        .border_t_1()
                                        .border_color(cx.theme().border)
                                        .child(
                                            h_flex()
                                                .justify_between()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .line_height(px(16.))
                                                        .truncate()
                                                        .text_xs()
                                                        .text_color(cx.theme().success)
                                                        .child(format!(
                                                            "{}: {ch_name}",
                                                            t!("app.members.in_voice_channel")
                                                        )),
                                                )
                                                .child(
                                                    Button::new((
                                                        "ctx-jump-ch",
                                                        ch_id.raw() as u64,
                                                    ))
                                                    .outline()
                                                    .xsmall()
                                                    .px_2()
                                                    .flex_shrink_0()
                                                    .label(t!("app.members.jump_to_channel"))
                                                    .on_click(move |_, _, cx| {
                                                        with_store(&store_jump, cx, |s, cx| {
                                                            s.close_member_menu(cx);
                                                            s.select_channel(Some(ch_id), cx);
                                                        });
                                                    }),
                                                ),
                                        ),
                                )
                            },
                        )
                    })
                    .when_some(audio_controls, |card, controls| {
                        card.child(
                            div()
                                .pt_2p5()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child(controls),
                        )
                    })
                    .when(has_mgmt_actions, |card| {
                        card.child(
                            v_flex()
                                .gap_0p5()
                                .pt_2p5()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .when(can_rename_member, |list| {
                                    list.child(
                                        context_menu_button(
                                            "ctx-rename-member",
                                            IconName::Pencil,
                                            t!("app.members.rename_action"),
                                        )
                                        .ghost()
                                        .on_click(
                                            move |_, window, cx| {
                                                with_store(&store_rename, cx, |s, cx| {
                                                    s.close_member_menu(cx);
                                                });
                                                open_rename_member_dialog(
                                                    store_rename.clone(),
                                                    uid,
                                                    nick_for_rename.clone(),
                                                    window,
                                                    cx,
                                                );
                                            },
                                        ),
                                    )
                                })
                                .when(can_assign_role, |list| {
                                    list.child(
                                        context_menu_button(
                                            "ctx-assign-role",
                                            IconName::Shield,
                                            t!("app.members.assign_role_action"),
                                        )
                                        .ghost()
                                        .on_click(
                                            move |_, window, cx| {
                                                with_store(&store_role, cx, |s, cx| {
                                                    s.close_member_menu(cx);
                                                });
                                                open_assign_role_dialog(
                                                    store_role.clone(),
                                                    uid,
                                                    nick_for_role.clone(),
                                                    default_scope,
                                                    window,
                                                    cx,
                                                );
                                            },
                                        ),
                                    )
                                })
                                .when(can_mute_member, |list| {
                                    list.child(
                                        context_menu_button(
                                            "ctx-mute-member",
                                            IconName::MicOff,
                                            t!("app.members.mute_action"),
                                        )
                                        .ghost()
                                        .on_click(
                                            move |_, window, cx| {
                                                with_store(&store_mute, cx, |s, cx| {
                                                    s.close_member_menu(cx);
                                                });
                                                open_member_mute_dialog(
                                                    store_mute.clone(),
                                                    uid,
                                                    nick_for_mute.clone(),
                                                    default_scope,
                                                    window,
                                                    cx,
                                                );
                                            },
                                        ),
                                    )
                                }),
                        )
                    })
                    .when(has_enforce_actions, |card| {
                        card.child(
                            v_flex()
                                .gap_0p5()
                                .pt_2p5()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .when(can_kick_member, |list| {
                                    list.child(
                                        context_menu_button_loading(
                                            "ctx-kick-member",
                                            IconName::UserMinus,
                                            t!("app.server_settings.members.kick"),
                                            member_busy,
                                        )
                                        .ghost()
                                        .on_click(
                                            move |_, window, cx| {
                                                with_store(&store_kick, cx, |s, cx| {
                                                    s.close_member_menu(cx);
                                                    s.admin_kick_user(uid, window, cx);
                                                });
                                            },
                                        ),
                                    )
                                })
                                .when(can_ban_member, |list| {
                                    list.child(
                                        context_menu_button(
                                            "ctx-ban-member",
                                            IconName::Ban,
                                            if target_is_banned {
                                                t!("app.server_settings.members.unban")
                                            } else {
                                                t!("app.server_settings.members.ban")
                                            },
                                        )
                                        .disabled(member_busy)
                                        .map(|btn| {
                                            if target_is_banned {
                                                btn.ghost()
                                            } else {
                                                btn.danger().ghost()
                                            }
                                        })
                                        .on_click(
                                            move |_, window, cx| {
                                                with_store(&store_ban, cx, |s, cx| {
                                                    s.close_member_menu(cx);
                                                });
                                                if target_is_banned {
                                                    with_store(&store_ban, cx, |s, cx| {
                                                        s.admin_set_banned(
                                                            uid, false, false, window, cx,
                                                        );
                                                    });
                                                } else {
                                                    let store_confirm = store_ban.clone();
                                                    open_confirm_dialog(
                                                        store_ban.clone(),
                                                        PendingOp::MemberAction(uid),
                                                        "ctx-confirm-ban",
                                                        t!("app.confirm.ban_member_title"),
                                                        Some(nick_for_ban.clone().into()),
                                                        t!("app.confirm.ban_member_desc"),
                                                        t!("app.server_settings.members.ban"),
                                                        move |window, cx| {
                                                            with_store(
                                                                &store_confirm,
                                                                cx,
                                                                |s, cx| {
                                                                    s.admin_set_banned(
                                                                        uid, true, true, window, cx,
                                                                    );
                                                                },
                                                            );
                                                        },
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            },
                                        ),
                                    )
                                }),
                        )
                    }),
            ),
    )
    .with_priority(1)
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

/// Renders a native `gpui-kit` dropdown button matching `SettingField::dropdown` identically,
/// allowing custom `SettingItem::render` rows with `12px` descriptions to preserve native
/// dropdown appearance and menu alignment.
pub fn setting_dropdown_button(
    id: impl Into<ElementId>,
    accessible_title: impl Into<SharedString>,
    options: Vec<(SharedString, SharedString)>,
    current_value: SharedString,
    size: Size,
    on_select: impl Fn(SharedString, &mut App) + Clone + 'static,
) -> impl IntoElement {
    let selected_label = options
        .iter()
        .find(|(value, _)| *value == current_value)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| current_value.clone());
    let title = accessible_title.into();

    Button::new(id)
        .accessibility_label(format!("{title}: {selected_label}"))
        .label(selected_label)
        .dropdown_caret(true)
        .outline()
        .with_size(size)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let on_select = on_select.clone();
            options.iter().fold(menu, |menu, (value, label)| {
                let checked = *value == current_value;
                let value = value.clone();
                let on_select = on_select.clone();
                menu.item(PopupMenuItem::new(label.clone()).checked(checked).on_click(
                    move |_, _, cx| {
                        on_select(value.clone(), cx);
                    },
                ))
            })
        })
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

/// Returns up to 2 uppercase monogram letters for a server display name.
pub fn server_monogram(name: &str) -> String {
    let chars: Vec<char> = name
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect();
    if chars.len() >= 2 {
        chars.into_iter().collect::<String>().to_uppercase()
    } else {
        name.chars().take(2).collect::<String>().to_uppercase()
    }
}

/// Renders `rows` animated skeleton placeholders matching standard administrative list tables
/// (optional circular avatar, primary + secondary text lines, badge pill, and trailing action).
pub fn render_list_skeleton(rows: usize, with_avatar: bool, cx: &App) -> impl IntoElement {
    const PRIMARY_WIDTHS: [f32; 3] = [148.0, 184.0, 128.0];
    const SECONDARY_WIDTHS: [f32; 3] = [96.0, 124.0, 84.0];

    v_flex().w_full().children((0..rows).map(|idx| {
        let primary_w = PRIMARY_WIDTHS[idx % PRIMARY_WIDTHS.len()];
        let secondary_w = SECONDARY_WIDTHS[idx % SECONDARY_WIDTHS.len()];

        h_flex()
            .w_full()
            .gap_4()
            .items_center()
            .justify_between()
            .when(idx > 0, |row| {
                row.mt_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .when(with_avatar, |row| {
                        row.child(Skeleton::new().size(px(32.)).rounded_full().flex_shrink_0())
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .child(Skeleton::new().w(px(primary_w)).h(px(14.)).rounded_sm())
                            .child(
                                Skeleton::new()
                                    .secondary()
                                    .w(px(secondary_w))
                                    .h(px(12.))
                                    .rounded_sm(),
                            ),
                    ),
            )
            .child(
                Skeleton::new()
                    .secondary()
                    .w(px(64.))
                    .h(px(20.))
                    .rounded_md()
                    .flex_shrink_0(),
            )
            .child(
                Skeleton::new()
                    .w(px(76.))
                    .h(px(26.))
                    .rounded_md()
                    .flex_shrink_0(),
            )
    }))
}

/// Renders the full 3-column workspace skeleton mirroring the channel tree, center stage,
/// and optional right member directory during initial server sync or server switches.
pub fn render_workspace_skeleton(right_open: bool, cx: &App) -> impl IntoElement {
    const CHANNEL_WIDTHS: [f32; 4] = [116.0, 140.0, 98.0, 128.0];
    const MEMBER_WIDTHS: [f32; 4] = [104.0, 128.0, 92.0, 118.0];

    let channel_sidebar = v_flex()
        .w(CHANNEL_SIDEBAR_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(cx.theme().sidebar)
        .border_r_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .h(HEADER_HEIGHT)
                .px_3()
                .gap_2()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(Skeleton::new().w(px(120.)).h(px(16.)).rounded_sm())
                .child(
                    Skeleton::new()
                        .secondary()
                        .w(px(36.))
                        .h(px(18.))
                        .rounded_md(),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .w_full()
                .px_3()
                .py_3()
                .gap_4()
                .children((0..2).map(|group_idx| {
                    v_flex()
                        .w_full()
                        .gap_2()
                        .when(group_idx > 0, |col| {
                            col.pt_3().border_t_1().border_color(cx.theme().border)
                        })
                        .child(
                            Skeleton::new()
                                .secondary()
                                .w(px(82.))
                                .h(px(12.))
                                .rounded_sm(),
                        )
                        .children((0..3).map(|row_idx| {
                            let label_w = CHANNEL_WIDTHS[(group_idx * 3 + row_idx) % 4];
                            h_flex()
                                .w_full()
                                .h(px(28.))
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Skeleton::new()
                                                .secondary()
                                                .size(px(14.))
                                                .rounded_sm()
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            Skeleton::new().w(px(label_w)).h(px(14.)).rounded_sm(),
                                        ),
                                )
                                .child(
                                    Skeleton::new()
                                        .secondary()
                                        .w(px(28.))
                                        .h(px(12.))
                                        .rounded_sm(),
                                )
                        }))
                })),
        )
        .child(
            h_flex()
                .h(SELF_BAR_HEIGHT)
                .w_full()
                .px_3()
                .gap_2p5()
                .items_center()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(Skeleton::new().size(px(32.)).rounded_full().flex_shrink_0())
                .child(
                    v_flex()
                        .flex_1()
                        .gap_1p5()
                        .child(Skeleton::new().w(px(96.)).h(px(14.)).rounded_sm())
                        .child(
                            Skeleton::new()
                                .secondary()
                                .w(px(64.))
                                .h(px(10.))
                                .rounded_sm(),
                        ),
                ),
        );

    let center_stage =
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .h(HEADER_HEIGHT)
                    .px_4()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(Skeleton::new().w(px(144.)).h(px(16.)).rounded_sm())
                            .child(
                                Skeleton::new()
                                    .secondary()
                                    .w(px(48.))
                                    .h(px(18.))
                                    .rounded_md(),
                            ),
                    )
                    .child(Skeleton::new().size(px(28.)).rounded_md()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .w_full()
                    .p_6()
                    .gap_6()
                    .child(
                        div()
                            .grid()
                            .grid_cols(3)
                            .w_full()
                            .gap_3()
                            .children((0..3).map(|_| {
                                panel_card(cx)
                                    .w_full()
                                    .gap_2()
                                    .child(
                                        Skeleton::new()
                                            .secondary()
                                            .w(px(88.))
                                            .h(px(12.))
                                            .rounded_sm(),
                                    )
                                    .child(Skeleton::new().w(px(56.)).h(px(22.)).rounded_sm())
                            })),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap_3()
                            .child(Skeleton::new().w(px(156.)).h(px(16.)).rounded_sm())
                            .child(div().grid().grid_cols(2).w_full().gap_3().children(
                                (0..4).map(|_| {
                                    panel_card(cx)
                                        .w_full()
                                        .gap_4()
                                        .child(
                                            h_flex()
                                                .justify_between()
                                                .items_center()
                                                .child(
                                                    Skeleton::new()
                                                        .w(px(136.))
                                                        .h(px(16.))
                                                        .rounded_sm(),
                                                )
                                                .child(
                                                    Skeleton::new()
                                                        .secondary()
                                                        .w(px(40.))
                                                        .h(px(18.))
                                                        .rounded_md(),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .justify_between()
                                                .items_center()
                                                .child(
                                                    Skeleton::new()
                                                        .secondary()
                                                        .w(px(110.))
                                                        .h(px(12.))
                                                        .rounded_sm(),
                                                )
                                                .child(
                                                    Skeleton::new()
                                                        .w(px(72.))
                                                        .h(px(28.))
                                                        .rounded_md(),
                                                ),
                                        )
                                }),
                            )),
                    ),
            );

    let member_sidebar = v_flex()
        .w(MEMBER_SIDEBAR_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(cx.theme().sidebar)
        .border_l_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .h(HEADER_HEIGHT)
                .px_3()
                .items_center()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(Skeleton::new().w_full().h(px(30.)).rounded_md()),
        )
        .child(
            v_flex()
                .flex_1()
                .w_full()
                .px_3()
                .py_3()
                .gap_3()
                .child(
                    Skeleton::new()
                        .secondary()
                        .w(px(72.))
                        .h(px(12.))
                        .rounded_sm(),
                )
                .children((0..5).map(|idx| {
                    h_flex()
                        .items_center()
                        .gap_2p5()
                        .child(Skeleton::new().size(px(28.)).rounded_full().flex_shrink_0())
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(
                                    Skeleton::new()
                                        .w(px(MEMBER_WIDTHS[idx % 4]))
                                        .h(px(13.))
                                        .rounded_sm(),
                                )
                                .child(
                                    Skeleton::new()
                                        .secondary()
                                        .w(px(64.))
                                        .h(px(10.))
                                        .rounded_sm(),
                                ),
                        )
                }))
                .child(
                    div()
                        .pt_3()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            Skeleton::new()
                                .secondary()
                                .w(px(68.))
                                .h(px(12.))
                                .rounded_sm(),
                        ),
                )
                .children((0..3).map(|idx| {
                    h_flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            Skeleton::new()
                                .secondary()
                                .size(px(28.))
                                .rounded_full()
                                .flex_shrink_0(),
                        )
                        .child(
                            Skeleton::new()
                                .secondary()
                                .w(px(MEMBER_WIDTHS[(idx + 2) % 4]))
                                .h(px(13.))
                                .rounded_sm(),
                        )
                })),
        );

    h_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(channel_sidebar)
        .child(center_stage)
        .when(right_open, |row| row.child(member_sidebar))
}
