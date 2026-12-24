//! Center main stage: active voice participant grid, preview room, text/announcement
//! placeholder, and community overview landing view.

use crate::app::{
    ActiveOverlay, AppSettingsTab, AppStore, CapsuleFlyout, MemberContextMenu, PendingOp,
    with_store,
};
use crate::ui::components::{
    BannerTone, HoverButtonKind, IconLabel, SpeakingRing, VoiceMemberMuteIcons, accent_tag,
    avatar_with_status, danger_tag, hover_button, hover_expand_button, hover_labeled_button,
    hover_surface, lerp_oklab, secondary_tag, signal_status_content, speaking_card_surface,
    status_banner, voice_member_mute_icons,
};
use crate::ui::tokens::{
    CHANNEL_SIDEBAR_WIDTH, DEBUG_PANEL_WIDTH, HEADER_HEIGHT, MEMBER_SIDEBAR_WIDTH,
    SERVER_RAIL_WIDTH, VOICE_CARD_HEIGHT, VOICE_CARD_MIN_WIDTH, VOICE_LATENCY_BUTTON_WIDTH,
    floating_capsule_bg, meta_text, modal_heading, panel_card, section_heading, stage_header_bg,
    stage_surface_bg, ui_rem, workspace_card_bg, workspace_divider_border,
};
use crate::ui::voice_flyouts::{
    render_audio_processing_flyout, render_capsule_click_slot, render_capsule_hover_slot,
    render_desktop_audio_flyout, render_mic_flyout, render_record_flyout, render_signal_flyout,
    render_speaker_flyout,
};
use client_core::model::{
    ActiveMute, Channel, ChannelMode, MuteKind, ServerSnapshot, Visibility,
    format_recording_duration,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size, StyledExt as _, TITLE_BAR_HEIGHT,
    h_flex, scroll::ScrollableElement as _, spinner::Spinner, v_flex, window_paddings,
};
use gpui_kit::{
    Anchor, App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Renders the adaptive center stage column.
pub fn render_main_stage(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let selected = store
        .read(cx)
        .selected_channel_id()
        .and_then(|id| snap.channel_by_id(id));
    let right_open = store.read(cx).right_sidebar_open();
    let header = render_stage_header(store, snap, selected, right_open, cx);
    let body = match selected {
        Some(channel) if channel.mode == ChannelMode::Voice => {
            render_voice_stage(store, snap, channel, window, cx).into_any_element()
        }
        Some(channel) => render_non_voice_placeholder(channel, cx).into_any_element(),
        None => render_community_overview(store, snap, window, cx).into_any_element(),
    };
    let capsule = if snap.self_state.voice_authority.is_some() {
        Some(render_floating_voice_capsule(store, snap, window, cx))
    } else {
        None
    };

    let wallpaper_opacity = store.read(cx).workspace_background_opacity();
    v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .bg(stage_surface_bg(wallpaper_opacity, cx))
        .child(header)
        .child(body)
        .when_some(capsule, |this, bar| this.child(bar))
}

// Computes the usable inner width of the center stage after subtracting window shadow paddings,
// sidebars, and `p_6` horizontal padding.
fn stage_inner_width(window: &Window, store: &Entity<AppStore>, cx: &App) -> f32 {
    let rem = window.rem_size();
    let wp = window_paddings(window);
    let viewport_w =
        f32::from(window.viewport_size().width) - f32::from(wp.left) - f32::from(wp.right);
    let state = store.read(cx);
    let mut reserved = f32::from(SERVER_RAIL_WIDTH.to_pixels(rem))
        + f32::from(CHANNEL_SIDEBAR_WIDTH.to_pixels(rem));
    if state.right_sidebar_open() {
        reserved += f32::from(MEMBER_SIDEBAR_WIDTH.to_pixels(rem));
    }
    if state.debug_panel_open() {
        reserved += f32::from(DEBUG_PANEL_WIDTH.to_pixels(rem));
    }
    // Subtract the stage's `p_6` (`1.5rem * 2`) horizontal padding.
    let pad_x = f32::from(ui_rem(48.).to_pixels(rem));
    (viewport_w - reserved - pad_x).max(1.0)
}

// Computes the responsive `auto-fill` column count for a pre-measured stage width so cards
// stretch evenly across leftover horizontal space whenever remaining width cannot fit another card.
fn grid_cols_for_width(inner_w: f32, min_card_width: f32, gap: f32) -> u16 {
    let clamped = inner_w.max(min_card_width);
    (((clamped + gap) / (min_card_width + gap)).floor() as u16).max(1)
}

// Renders the 48px stage header with channel metadata, preview CTA, and right-sidebar toggle.
fn render_stage_header(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    selected: Option<&Channel>,
    right_open: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let local_voice_ch = snap.local_voice_channel_id();
    let wallpaper_opacity = store.read(cx).workspace_background_opacity();

    h_flex()
        .h(HEADER_HEIGHT)
        .px_4()
        .gap_2()
        .items_center()
        .justify_between()
        .bg(stage_header_bg(wallpaper_opacity, cx))
        .border_b_1()
        .border_color(workspace_divider_border(wallpaper_opacity, cx))
        .child(match selected {
            Some(channel) => {
                let icon = match channel.mode {
                    ChannelMode::Voice => IconName::Volume2,
                    ChannelMode::Text => IconName::Hash,
                    ChannelMode::Announcement => IconName::Megaphone,
                };
                let count = snap.members_in_channel(channel.id).len();
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(
                        IconLabel::new(icon, channel.name.clone())
                            .small()
                            .icon_color(cx.theme().muted_foreground)
                            .font_semibold(),
                    )
                    .child(
                        secondary_tag(if channel.visibility == Visibility::Private {
                            t!("app.common.private")
                        } else {
                            t!("app.common.public")
                        })
                        .flex_shrink_0(),
                    )
                    .when(channel.temporary, |this| {
                        this.child(secondary_tag(t!("app.common.temporary")).flex_shrink_0())
                    })
                    .when(channel.mode == ChannelMode::Voice, |this| {
                        this.child(
                            secondary_tag(format!("{count}/{}", channel.capacity)).flex_shrink_0(),
                        )
                    })
                    .into_any_element()
            }
            None => div()
                .flex_1()
                .min_w_0()
                .child(
                    IconLabel::new(IconName::Server, t!("app.channel.overview_title"))
                        .small()
                        .icon_color(cx.theme().muted_foreground)
                        .font_semibold(),
                )
                .into_any_element(),
        })
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .when_some(selected, |this, channel| {
                    if channel.mode != ChannelMode::Voice || local_voice_ch == Some(channel.id) {
                        return this;
                    }
                    let count = snap.members_in_channel(channel.id).len();
                    let full = count >= usize::from(channel.capacity);
                    let ch_id = channel.id;
                    let joining_this = store.read(cx).joining_voice_channel_id() == Some(ch_id);
                    let voice_busy = store.read(cx).is_joining_voice()
                        || store.read(cx).is_pending(&PendingOp::VoiceLeave);
                    let label = if full {
                        t!("app.channel.channel_full")
                    } else if local_voice_ch.is_some() {
                        t!("app.channel.switch_voice")
                    } else {
                        t!("app.channel.join_voice")
                    };
                    let store = store.clone();
                    this.child(
                        hover_labeled_button(
                            "stage-header-join-voice",
                            HoverButtonKind::Primary,
                            IconName::Volume2,
                            label,
                            Size::Small,
                            joining_this,
                            move |btn| {
                                btn.on_click(move |_, window, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.join_voice_channel(ch_id, window, cx);
                                    });
                                })
                            },
                        )
                        .disabled(full || (voice_busy && !joining_this)),
                    )
                })
                .child({
                    let store = store.clone();
                    hover_button(
                        "stage-toggle-right-sidebar",
                        HoverButtonKind::Ghost,
                        move |btn| {
                            btn.small()
                                .size_7()
                                .icon(Icon::new(if right_open {
                                    IconName::PanelRightClose
                                } else {
                                    IconName::PanelRightOpen
                                }))
                                .tooltip(t!("app.members.toggle_sidebar"))
                                .on_click(move |_, _, cx| {
                                    with_store(&store, cx, |s, cx| s.toggle_right_sidebar(cx));
                                })
                        },
                    )
                }),
        )
}

// Renders either the active joined voice stage or a preview of another voice channel.
fn render_voice_stage(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    channel: &Channel,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let local_joined = snap.local_voice_channel_id() == Some(channel.id);
    let members = snap.members_in_channel(channel.id);
    let users_by_id = snap.user_index();
    let ch_id = channel.id;
    let full = members.len() >= usize::from(channel.capacity);
    let store_ref = store.read(cx);
    let active_sid = store_ref.active_server_id();
    let local_audio = store_ref.local_audio();
    let telemetry = store_ref.telemetry().read(cx);
    let rem = window.rem_size();
    let gap = f32::from(ui_rem(16.).to_pixels(rem));
    let min_card_w = f32::from(VOICE_CARD_MIN_WIDTH.to_pixels(rem));
    let inner_w = stage_inner_width(window, store, cx).max(min_card_w);
    let cols = grid_cols_for_width(inner_w, min_card_w, gap);
    let partial_single_row = !members.is_empty() && members.len() < usize::from(cols);
    let cell_w =
        ((inner_w - gap * f32::from(cols.saturating_sub(1))) / f32::from(cols)).max(min_card_w);

    let rows = members.len().div_ceil(usize::from(cols));
    let pad_y = f32::from(ui_rem(48.).to_pixels(rem));
    let content_h = rows as f32 * f32::from(VOICE_CARD_HEIGHT.to_pixels(rem))
        + rows.saturating_sub(1) as f32 * gap
        + pad_y;
    let wp = window_paddings(window);
    let capsule_h = if snap.self_state.voice_authority.is_some() {
        f32::from(ui_rem(76.).to_pixels(rem))
    } else {
        0.0
    };
    let stage_h = f32::from(window.viewport_size().height)
        - f32::from(wp.top)
        - f32::from(wp.bottom)
        - f32::from(TITLE_BAR_HEIGHT)
        - f32::from(HEADER_HEIGHT.to_pixels(rem))
        - capsule_h;
    let fits_stage_vertically = content_h <= stage_h;
    let active_channel_mutes: Vec<&ActiveMute> = snap
        .active_mutes_for_channel(ch_id)
        .into_iter()
        .filter(|m| matches!(m.kind, MuteKind::Voice | MuteKind::DesktopAudio))
        .collect();
    let self_mute_banner = format_self_mute_banner(&active_channel_mutes);

    v_flex()
        .flex_1()
        .min_h_0()
        .justify_between()
        .when_some(self_mute_banner, |col, msg| {
            col.child(div().px_6().pt_4().flex_shrink_0().child(status_banner(
                "voice-self-muted-banner",
                BannerTone::Warning,
                msg,
                cx,
            )))
        })
        .child(if members.is_empty() {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_4()
                .child(
                    Icon::new(IconName::Volume2)
                        .large()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("app.channel.empty_voice")),
                )
                .when(!local_joined, |this| {
                    let joining_this = store.read(cx).joining_voice_channel_id() == Some(ch_id);
                    let voice_busy = store.read(cx).is_joining_voice()
                        || store.read(cx).is_pending(&PendingOp::VoiceLeave);
                    let store = store.clone();
                    let label = if snap.local_voice_channel_id().is_some() {
                        t!("app.channel.switch_voice").to_string()
                    } else {
                        t!("app.channel.join_voice").to_string()
                    };
                    this.child(
                        hover_labeled_button(
                            "stage-empty-join",
                            HoverButtonKind::Primary,
                            IconName::Volume2,
                            label,
                            Size::Medium,
                            joining_this,
                            move |btn| {
                                btn.on_click(move |_, window, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.join_voice_channel(ch_id, window, cx);
                                    });
                                })
                            },
                        )
                        .disabled(full || (voice_busy && !joining_this)),
                    )
                })
                .into_any_element()
        } else {
            let cards = members.into_iter().map(|membership| {
                let uid = membership.user_id;
                let user = users_by_id.get(&uid).copied();
                let nick = user
                    .map(|u| u.nickname.clone())
                    .unwrap_or_else(|| uid.to_string());
                let is_self = uid == snap.self_state.id;
                let avatar_name = if is_self {
                    snap.self_state.avatar.as_deref()
                } else {
                    user.and_then(|u| u.avatar.as_deref())
                };
                let avatar_image = store_ref.avatar_source(avatar_name);
                let self_server_voice_muted = is_self && snap.is_self_server_muted_voice();
                let self_server_desktop_muted = is_self && snap.is_self_server_muted_desktop();
                let member_deafened = if is_self {
                    local_audio.is_deafened()
                } else {
                    membership.deafened
                };
                let member_muted = if is_self {
                    local_audio.is_mic_muted() || self_server_voice_muted
                } else {
                    membership.muted
                };
                let speaking = local_joined
                    && !member_muted
                    && (telemetry.is_speaking(active_sid, uid)
                        || (is_self
                            && !local_audio.is_mic_muted()
                            && !self_server_voice_muted
                            && local_audio.input_mode
                                == client_core::model::LocalInputMode::PushToTalk
                            && store_ref.is_ptt_active()));
                let desktop = local_joined
                    && (telemetry.has_desktop_audio(active_sid, uid)
                        || (is_self
                            && local_audio.local_desktop_audio_sharing
                            && !self_server_desktop_muted));
                let mix = store_ref.user_audio(uid);
                let speaking_ring = if !speaking {
                    SpeakingRing::None
                } else if !is_self && mix.is_mic_muted() {
                    SpeakingRing::Muted
                } else {
                    SpeakingRing::Active {
                        level: telemetry.speaking_level_for(active_sid, uid, is_self),
                    }
                };
                let desktop_muted = !is_self && mix.is_desktop_muted();
                let mute_icons = VoiceMemberMuteIcons::resolve(
                    is_self,
                    member_muted,
                    member_deafened,
                    mix.is_mic_muted(),
                );

                let store_left = store.clone();
                let store_right = store.clone();
                let wallpaper_opacity = store.read(cx).workspace_background_opacity();
                let card_id = ("voice-card", uid.raw() as u64);
                speaking_card_surface(card_id, speaking_ring, move |card_visual, cx| {
                    v_flex()
                        .id(card_id)
                        .relative()
                        .map(|card| {
                            if partial_single_row {
                                card.w(px(cell_w)).flex_shrink_0()
                            } else {
                                card.w_full()
                            }
                        })
                        .min_w_0()
                        .h(VOICE_CARD_HEIGHT)
                        .p_4()
                        .gap_3()
                        .rounded_xl()
                        .bg(card_visual.background)
                        .border_2()
                        .border_color(card_visual.border)
                        .when(!card_visual.shadows.is_empty(), |card| {
                            card.shadow(card_visual.shadows)
                        })
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .when_some(card_visual.backlight_bottom, |card, glow_bottom| {
                            card.child(div().absolute().inset_0().rounded_xl().bg(linear_gradient(
                                0.0,
                                linear_color_stop(glow_bottom, 0.0),
                                linear_color_stop(cx.theme().transparent, 0.45),
                            )))
                        })
                        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                            cx.stop_propagation();
                            with_store(&store_left, cx, |s, cx| {
                                s.open_member_menu(
                                    MemberContextMenu {
                                        user_id: uid,
                                        position: event.position,
                                        show_directory_details: false,
                                    },
                                    cx,
                                );
                            });
                        })
                        .on_mouse_down(MouseButton::Right, move |event, _, cx| {
                            cx.stop_propagation();
                            with_store(&store_right, cx, |s, cx| {
                                s.open_member_menu(
                                    MemberContextMenu {
                                        user_id: uid,
                                        position: event.position,
                                        show_directory_details: false,
                                    },
                                    cx,
                                );
                            });
                        })
                        // Pin optional desktop-audio tag outside flex flow so every card's
                        // avatar and name stay locked on the exact same horizontal line.
                        .when(desktop, |this| {
                            this.child(div().absolute().top_3().left_3().child(if desktop_muted {
                                danger_tag(
                                    h_flex()
                                        .items_center()
                                        .gap_1()
                                        .child(Icon::new(IconName::VolumeX).xsmall())
                                        .child(t!("app.voice.desktop_audio_badge")),
                                )
                            } else {
                                accent_tag(t!("app.voice.desktop_audio_badge"))
                            }))
                        })
                        .child(
                            avatar_with_status(
                                &nick,
                                avatar_image,
                                Size::Medium,
                                None,
                                speaking_ring,
                                cx,
                            )
                            .speaking_id(("voice-card-avatar", uid.raw() as u64)),
                        )
                        .child(
                            h_flex()
                                .max_w_full()
                                .min_w_0()
                                .justify_center()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .min_w_0()
                                        .line_height(ui_rem(20.))
                                        .truncate()
                                        .text_sm()
                                        .font_semibold()
                                        .child(nick),
                                )
                                .when_some(
                                    voice_member_mute_icons(mute_icons, cx),
                                    |this, icons| this.child(icons),
                                ),
                        )
                })
                .wallpaper_opacity(wallpaper_opacity)
            });

            // When fewer cards than one full row exist, center them horizontally as a cohesive
            // row at responsive cell width; when all rows fit vertically, center the whole grid
            // inside the voice panel without scrollbars.
            let grid_content = if partial_single_row {
                h_flex()
                    .w_full()
                    .justify_center()
                    .items_center()
                    .gap_4()
                    .children(cards)
                    .into_any_element()
            } else {
                div()
                    .grid()
                    .grid_cols(cols)
                    .w_full()
                    .gap_4()
                    .children(cards)
                    .into_any_element()
            };

            if fits_stage_vertically {
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p_6()
                    .items_center()
                    .justify_center()
                    .child(grid_content)
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p_6()
                    .overflow_y_scrollbar()
                    .child(grid_content)
                    .into_any_element()
            }
        })
}

// Renders the persistent floating voice control bar at the bottom of the main stage
// whenever the user has an active voice session (either on this device or another device).
fn render_floating_voice_capsule(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let Some(auth) = &snap.self_state.voice_authority else {
        return div().into_any_element();
    };
    let channel_id = auth.channel_id;
    let channel_name = snap
        .channel_by_id(channel_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| channel_id.to_string());

    if snap.other_device_owns_voice() {
        let joining_this = store.read(cx).joining_voice_channel_id() == Some(channel_id);
        let voice_busy =
            store.read(cx).is_joining_voice() || store.read(cx).is_pending(&PendingOp::VoiceLeave);
        return h_flex()
            .w_full()
            .px_4()
            .pb_5()
            .justify_center()
            .child(
                h_flex()
                    .max_w_full()
                    .min_w_0()
                    .p_2()
                    .gap_2p5()
                    .items_center()
                    .rounded_xl()
                    .bg(floating_capsule_bg(
                        store.read(cx).workspace_background_opacity(),
                        cx,
                    ))
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        div().min_w_0().pl_1().child(
                            IconLabel::new(
                                IconName::Radio,
                                format!("{} · {channel_name}", t!("app.voice.other_device_active")),
                            )
                            .small()
                            .color(cx.theme().info)
                            .font_medium(),
                        ),
                    )
                    .child({
                        let store = store.clone();
                        hover_button(
                            "capsule-takeover-voice",
                            HoverButtonKind::Primary,
                            move |btn| {
                                btn.small()
                                    .flex_shrink_0()
                                    .label(t!("app.voice.take_over"))
                                    .on_click(move |_, window, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.join_voice_channel(channel_id, window, cx);
                                        });
                                    })
                            },
                        )
                        .loading(joining_this)
                        .disabled(voice_busy && !joining_this)
                    }),
            )
            .into_any_element();
    }

    let store_ref = store.read(cx);
    let local_audio = store_ref.local_audio().clone();
    let stats = store_ref
        .telemetry()
        .read(cx)
        .voice_stats(store_ref.active_server_id())
        .cloned()
        .unwrap_or_else(|| snap.voice_stats.clone());
    let encrypted = auth.encrypted;
    let active_flyout = store.read(cx).capsule_flyout();
    let validating_path = store.read(cx).is_voice_validating();
    let leaving_voice = store.read(cx).is_pending(&PendingOp::VoiceLeave);
    let joining_any = store.read(cx).is_joining_voice();

    // Build only the currently hovered flyout panel so idle frames allocate nothing.
    let mic_flyout =
        (active_flyout == Some(CapsuleFlyout::Mic)).then(|| render_mic_flyout(store, window, cx));
    let speaker_flyout = (active_flyout == Some(CapsuleFlyout::Speaker))
        .then(|| render_speaker_flyout(store, window, cx));
    let record_flyout =
        (active_flyout == Some(CapsuleFlyout::Record)).then(|| render_record_flyout(store, cx));
    let desktop_supported = store.read(cx).desktop_audio_supported();
    let desktop_flyout = (active_flyout == Some(CapsuleFlyout::DesktopAudio) && desktop_supported)
        .then(|| render_desktop_audio_flyout(store, window, cx));
    let audio_proc_flyout = (active_flyout == Some(CapsuleFlyout::AudioProcessing))
        .then(|| render_audio_processing_flyout(store, cx));
    let signal_flyout = (active_flyout == Some(CapsuleFlyout::Signal))
        .then(|| render_signal_flyout(&stats, encrypted, cx));

    h_flex()
        .w_full()
        .px_4()
        .pb_5()
        .justify_center()
        .child(
            h_flex()
                .max_w_full()
                .min_w_0()
                .flex_wrap()
                .justify_center()
                .p_2()
                .gap_2()
                .items_center()
                .rounded_xl()
                .bg(floating_capsule_bg(
                    store.read(cx).workspace_background_opacity(),
                    cx,
                ))
                .border_1()
                .border_color(cx.theme().border)
                .child({
                    // Allow only the room-name pill to shrink and ellipsize if auxiliary sidebars
                    // (such as the docked F12 Debug Panel) temporarily narrow the center stage.
                    let room_pill = h_flex()
                        .items_center()
                        .gap_2()
                        .max_w(ui_rem(164.))
                        .min_w_0()
                        .child(if validating_path {
                            Spinner::new()
                                .xsmall()
                                .color(cx.theme().warning)
                                .into_any_element()
                        } else {
                            let dot_color = if snap.voice_stage
                                == client_core::model::VoiceConnectionStage::Disconnected
                            {
                                cx.theme().danger
                            } else {
                                cx.theme().success
                            };
                            div()
                                .size(ui_rem(8.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(dot_color)
                                .into_any_element()
                        })
                        .child(
                            div()
                                .min_w_0()
                                .line_height(ui_rem(20.))
                                .text_sm()
                                .font_medium()
                                .when(validating_path, |d| d.text_color(cx.theme().warning))
                                .truncate()
                                .child(channel_name),
                        );
                    let store = store.clone();
                    hover_button("capsule-active-room", HoverButtonKind::Ghost, move |btn| {
                        btn.flex_shrink(1.0)
                            .min_w_0()
                            .px_2()
                            .tooltip(if validating_path {
                                t!("app.voice.validating_path")
                            } else {
                                t!("app.title_bar.focus_voice_channel")
                            })
                            .on_click(move |_, _, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.select_channel(Some(channel_id), cx);
                                });
                            })
                            .child(room_pill)
                    })
                })
                .child(
                    div()
                        .w(px(1.))
                        .h(ui_rem(20.))
                        .flex_shrink_0()
                        .bg(cx.theme().border),
                )
                .child({
                    let server_muted_voice = snap.is_self_server_muted_voice();
                    let effective_mic_muted = local_audio.is_mic_muted() || server_muted_voice;
                    let store_btn = store.clone();
                    render_capsule_hover_slot(
                        "capsule-mic-slot",
                        CapsuleFlyout::Mic,
                        Anchor::BottomLeft,
                        store,
                        hover_button(
                            "capsule-mic",
                            if effective_mic_muted {
                                HoverButtonKind::Danger
                            } else {
                                HoverButtonKind::Secondary
                            },
                            move |btn| {
                                btn.when(server_muted_voice, |btn| {
                                    btn.tooltip(t!("app.voice.self_muted_voice"))
                                })
                                .icon(Icon::new(if effective_mic_muted {
                                    IconName::MicOff
                                } else {
                                    IconName::Mic
                                }))
                                .on_click(move |_, _, cx| {
                                    with_store(&store_btn, cx, |s, cx| s.toggle_local_mic(cx));
                                })
                            },
                        )
                        .disabled(server_muted_voice),
                        mic_flyout,
                        cx,
                    )
                })
                .child({
                    let store_btn = store.clone();
                    let deafened = local_audio.is_deafened();
                    render_capsule_hover_slot(
                        "capsule-speaker-slot",
                        CapsuleFlyout::Speaker,
                        Anchor::BottomLeft,
                        store,
                        hover_button(
                            "capsule-deafen",
                            if deafened {
                                HoverButtonKind::Danger
                            } else {
                                HoverButtonKind::Secondary
                            },
                            move |btn| {
                                btn.icon(Icon::new(if deafened {
                                    IconName::VolumeOff
                                } else {
                                    IconName::Volume2
                                }))
                                .on_click(move |_, _, cx| {
                                    with_store(&store_btn, cx, |s, cx| s.toggle_local_deafen(cx));
                                })
                            },
                        ),
                        speaker_flyout,
                        cx,
                    )
                })
                .child({
                    let store_btn = store.clone();
                    let record_open = active_flyout == Some(CapsuleFlyout::Record);
                    let leaving_voice = store.read(cx).is_pending(&PendingOp::VoiceLeave);
                    let rec_status = store.read(cx).recording_status().clone();
                    let is_recording = rec_status.is_recording();
                    let (kind, icon, label) = match rec_status.elapsed_ms() {
                        Some(elapsed_ms) => (
                            HoverButtonKind::Danger,
                            IconName::Square,
                            gpui_kit::SharedString::from(format_recording_duration(elapsed_ms)),
                        ),
                        None => (
                            HoverButtonKind::Secondary,
                            IconName::CircleDot,
                            gpui_kit::SharedString::from(t!("app.voice.record").to_string()),
                        ),
                    };
                    render_capsule_hover_slot(
                        "capsule-record-slot",
                        CapsuleFlyout::Record,
                        Anchor::BottomLeft,
                        store,
                        hover_expand_button("capsule-record", kind, icon, label, move |btn| {
                            btn.disabled(leaving_voice)
                                .when(is_recording, |btn| {
                                    btn.tooltip(t!("app.voice.stop_recording"))
                                })
                                .on_click(move |_, _, cx| {
                                    with_store(&store_btn, cx, |s, cx| s.toggle_recording(cx));
                                })
                        })
                        .keep_expanded(is_recording || record_open),
                        record_flyout,
                        cx,
                    )
                })
                .child({
                    let store_btn = store.clone();
                    let audio_proc_open = active_flyout == Some(CapsuleFlyout::AudioProcessing);
                    render_capsule_hover_slot(
                        "capsule-audio-proc-slot",
                        CapsuleFlyout::AudioProcessing,
                        Anchor::BottomLeft,
                        store,
                        hover_expand_button(
                            "capsule-audio-proc",
                            HoverButtonKind::Secondary,
                            IconName::AudioLines,
                            t!("app.voice.audio_settings"),
                            move |btn| {
                                btn.on_click(move |_, _, cx| {
                                    with_store(&store_btn, cx, |s, cx| {
                                        s.close_capsule_flyout(cx);
                                        s.set_overlay(
                                            ActiveOverlay::AppSettings(AppSettingsTab::Audio),
                                            cx,
                                        );
                                    });
                                })
                            },
                        )
                        .keep_expanded(audio_proc_open),
                        audio_proc_flyout,
                        cx,
                    )
                })
                .child({
                    let server_muted_desktop = snap.is_self_server_muted_desktop();
                    let desktop_disabled = !desktop_supported || server_muted_desktop;
                    let desktop_open =
                        active_flyout == Some(CapsuleFlyout::DesktopAudio) && desktop_supported;
                    let sharing_desktop = desktop_supported
                        && local_audio.local_desktop_audio_sharing
                        && !server_muted_desktop;
                    let kind = if !desktop_supported {
                        HoverButtonKind::Secondary
                    } else if server_muted_desktop {
                        HoverButtonKind::Danger
                    } else if sharing_desktop {
                        HoverButtonKind::Primary
                    } else {
                        HoverButtonKind::Secondary
                    };
                    let store_btn = store.clone();
                    render_capsule_click_slot(
                        "capsule-desktop-slot",
                        CapsuleFlyout::DesktopAudio,
                        Anchor::BottomLeft,
                        store,
                        hover_expand_button(
                            "capsule-desktop-audio",
                            kind,
                            if sharing_desktop {
                                IconName::Monitor
                            } else {
                                IconName::MonitorOff
                            },
                            t!("app.voice.share_audio"),
                            move |btn| {
                                btn.when(!desktop_supported, |btn| {
                                    btn.tooltip(t!("app.voice.desktop_audio_unsupported"))
                                })
                                .when(desktop_supported && server_muted_desktop, |btn| {
                                    btn.tooltip(t!("app.voice.self_muted_desktop"))
                                })
                                .on_click(move |_, _, cx| {
                                    with_store(&store_btn, cx, |s, cx| {
                                        s.toggle_desktop_audio_flyout(cx)
                                    });
                                })
                            },
                        )
                        .keep_expanded(desktop_open)
                        .disabled(desktop_disabled),
                        desktop_flyout,
                        cx,
                    )
                })
                .child(
                    hover_expand_button(
                        "capsule-soundboard",
                        HoverButtonKind::Secondary,
                        IconName::Sparkles,
                        t!("app.voice.soundboard"),
                        |btn| btn,
                    )
                    .disabled(true),
                )
                .child(render_capsule_hover_slot(
                    "capsule-signal-slot",
                    CapsuleFlyout::Signal,
                    Anchor::BottomRight,
                    store,
                    if validating_path {
                        let content = h_flex()
                            .items_center()
                            .min_w_0()
                            .gap_1p5()
                            .child(Spinner::new().xsmall().color(cx.theme().warning))
                            .child(
                                div()
                                    .min_w_0()
                                    .line_height(ui_rem(16.))
                                    .text_xs()
                                    .text_color(cx.theme().warning)
                                    .truncate()
                                    .child(t!("app.voice.connecting_short")),
                            );
                        hover_button("capsule-stats-btn", HoverButtonKind::Outline, move |btn| {
                            btn.w(VOICE_LATENCY_BUTTON_WIDTH)
                                .accessibility_label(t!("app.voice.validating_path"))
                                .child(content)
                        })
                        .into_any_element()
                    } else {
                        let latency_label: gpui_kit::SharedString =
                            format!("{}ms", stats.latency_ms).into();
                        let content = signal_status_content(
                            stats.congestion_level,
                            latency_label.clone(),
                            Size::Medium,
                            cx,
                        );
                        hover_button("capsule-stats-btn", HoverButtonKind::Outline, move |btn| {
                            btn.with_size(Size::Medium)
                                .w(VOICE_LATENCY_BUTTON_WIDTH)
                                .accessibility_label(latency_label)
                                .child(content)
                        })
                        .into_any_element()
                    },
                    signal_flyout,
                    cx,
                ))
                .child({
                    let store = store.clone();
                    hover_labeled_button(
                        "capsule-leave",
                        HoverButtonKind::Danger,
                        IconName::PhoneOff,
                        t!("app.channel.leave_voice"),
                        Size::Medium,
                        leaving_voice,
                        move |btn| {
                            btn.on_click(move |_, window, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.close_capsule_flyout(cx);
                                    s.leave_voice_channel(window, cx);
                                });
                            })
                        },
                    )
                    .disabled(joining_any)
                }),
        )
        .into_any_element()
}

// Renders the honest empty placeholder for `text` and `announcement` channels.
fn render_non_voice_placeholder(channel: &Channel, cx: &App) -> impl IntoElement {
    let icon = match channel.mode {
        ChannelMode::Announcement => IconName::Megaphone,
        _ => IconName::Hash,
    };
    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_3()
        .p_6()
        .child(
            Icon::new(icon)
                .large()
                .text_color(cx.theme().muted_foreground),
        )
        .child(modal_heading(channel.name.clone()))
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t!("app.channel.text_unavailable")),
        )
}

// Renders the community landing overview when no specific channel is selected.
fn render_community_overview(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let online_count = snap.online_member_count();
    let voice_channels = snap.voice_channels();
    let members_by_channel = snap.voice_members_by_channel();
    let local_voice_ch = snap.local_voice_channel_id();
    let rem = window.rem_size();
    let inner_w = stage_inner_width(window, store, cx);
    let cols = grid_cols_for_width(
        inner_w,
        f32::from(ui_rem(230.).to_pixels(rem)),
        f32::from(ui_rem(12.).to_pixels(rem)),
    );
    let store_ref = store.read(cx);
    let wallpaper_opacity = store_ref.workspace_background_opacity();
    let joining_ch = store_ref.joining_voice_channel_id();
    let voice_busy = store_ref.is_joining_voice() || store_ref.is_pending(&PendingOp::VoiceLeave);

    v_flex()
        .flex_1()
        .w_full()
        .p_6()
        .gap_6()
        .overflow_y_scrollbar()
        .child(
            div()
                .grid()
                .grid_cols(3)
                .w_full()
                .gap_3()
                .child(overview_stat_card(
                    t!("app.channel.online_members").into(),
                    online_count.to_string(),
                    wallpaper_opacity,
                    cx,
                ))
                .child(overview_stat_card(
                    t!("app.channel.total_channels").into(),
                    snap.channels.len().to_string(),
                    wallpaper_opacity,
                    cx,
                ))
                .child(overview_stat_card(
                    t!("app.common.version").into(),
                    snap.server_version.clone(),
                    wallpaper_opacity,
                    cx,
                )),
        )
        .child(
            v_flex()
                .w_full()
                .gap_3()
                .child(section_heading(t!("app.channel.active_voice_channels")))
                .child(div().grid().grid_cols(cols).w_full().gap_3().children(
                    voice_channels.into_iter().map(|ch| {
                        let ch_id = ch.id;
                        let count = members_by_channel.get(&ch_id).map_or(0, Vec::len);
                        let full = count >= usize::from(ch.capacity);
                        let already_joined = local_voice_ch == Some(ch_id);
                        let joining_this = joining_ch == Some(ch_id);
                        let join_label = if already_joined {
                            t!("app.members.in_voice_channel")
                        } else if full {
                            t!("app.channel.channel_full")
                        } else if local_voice_ch.is_some() {
                            t!("app.channel.switch_voice")
                        } else {
                            t!("app.channel.join_voice")
                        };

                        let card_id = ("overview-voice-card", ch_id.raw() as u64);
                        let ch_name = ch.name.clone();
                        let ch_capacity = ch.capacity;
                        let store_card = store.clone();
                        let store_btn = store.clone();
                        hover_surface(card_id, move |t, cx| {
                            panel_card(cx)
                                .id(card_id)
                                .bg(workspace_card_bg(wallpaper_opacity, cx))
                                .w_full()
                                .min_w_0()
                                .cursor_pointer()
                                .border_color(lerp_oklab(cx.theme().border, cx.theme().primary, t))
                                .on_click(move |event, window, cx| {
                                    if event.click_count() >= 2 && !voice_busy {
                                        with_store(&store_card, cx, |s, cx| {
                                            s.join_voice_channel(ch_id, window, cx);
                                        });
                                    } else {
                                        with_store(&store_card, cx, |s, cx| {
                                            s.select_channel(Some(ch_id), cx);
                                        });
                                    }
                                })
                                .child(
                                    h_flex()
                                        .w_full()
                                        .min_w_0()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                IconLabel::new(IconName::Volume2, ch_name)
                                                    .small()
                                                    .icon_color(cx.theme().muted_foreground)
                                                    .font_semibold(),
                                            ),
                                        )
                                        .child(
                                            secondary_tag(format!("{count}/{ch_capacity}"))
                                                .flex_shrink_0(),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .min_w_0()
                                        .justify_between()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .line_height(ui_rem(16.))
                                                .truncate()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(t!("app.channel.double_click_hint")),
                                        )
                                        .child(
                                            hover_button(
                                                ("overview-join-btn", ch_id.raw() as u64),
                                                if already_joined {
                                                    HoverButtonKind::Outline
                                                } else {
                                                    HoverButtonKind::Primary
                                                },
                                                move |b| {
                                                    b.small()
                                                        .flex_shrink_0()
                                                        .label(join_label)
                                                        .on_click(move |_, window, cx| {
                                                            with_store(&store_btn, cx, |s, cx| {
                                                                s.join_voice_channel(
                                                                    ch_id, window, cx,
                                                                );
                                                            });
                                                        })
                                                },
                                            )
                                            .loading(joining_this)
                                            .disabled(
                                                already_joined
                                                    || full
                                                    || (voice_busy && !joining_this),
                                            ),
                                        ),
                                )
                        })
                    }),
                )),
        )
}

// Renders one responsive KPI card on the community overview screen.
fn overview_stat_card(
    label: gpui_kit::SharedString,
    value: String,
    wallpaper_opacity: Option<f32>,
    cx: &App,
) -> impl IntoElement {
    panel_card(cx)
        .bg(workspace_card_bg(wallpaper_opacity, cx))
        .w_full()
        .min_w_0()
        .gap_1()
        .child(meta_text(label, cx))
        .child(modal_heading(value))
}

// Formats a concise localized banner summarizing active server-enforced voice/desktop mutes.
fn format_self_mute_banner(mutes: &[&ActiveMute]) -> Option<String> {
    if mutes.is_empty() {
        return None;
    }
    let has_voice = mutes.iter().any(|m| m.kind == MuteKind::Voice);
    let has_desktop = mutes.iter().any(|m| m.kind == MuteKind::DesktopAudio);
    let headline = match (has_voice, has_desktop) {
        (true, true) => t!("app.voice.self_muted_both").to_string(),
        (true, false) => t!("app.voice.self_muted_voice").to_string(),
        (false, true) => t!("app.voice.self_muted_desktop").to_string(),
        (false, false) => return None,
    };

    let primary = mutes
        .iter()
        .find(|m| m.kind == MuteKind::Voice)
        .or_else(|| mutes.first())?;
    let mut parts = vec![headline];
    let expiry_text = match primary.expires_at {
        None => t!("app.voice.self_muted_permanent").to_string(),
        Some(expires_ms) => {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
                .unwrap_or(0);
            let remaining_ms = expires_ms.saturating_sub(now_ms);
            if remaining_ms < 60_000 {
                t!("app.voice.self_muted_expires_soon").to_string()
            } else if remaining_ms < 3_600_000 {
                let mins = (remaining_ms + 59_999) / 60_000;
                t!("app.voice.self_muted_expires_mins", mins = mins).to_string()
            } else {
                let hours = (remaining_ms + 3_599_999) / 3_600_000;
                t!("app.voice.self_muted_expires_hours", hours = hours).to_string()
            }
        }
    };
    parts.push(expiry_text);
    if !primary.reason.trim().is_empty() {
        parts.push(primary.reason.trim().to_owned());
    }
    Some(parts.join(" · "))
}
