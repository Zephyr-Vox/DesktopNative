//! Left 240px navigation sidebar: server header, channel tree with expanded voice
//! members, and self presence/activity bar.

use crate::app::{
    AccountSettingsTab, ActiveOverlay, AppStore, MemberContextMenu, PendingOp, ServerSettingsTab,
    with_store,
};
use crate::model::{
    ActivityPrivacy, Channel, ChannelMode, CongestionLevel, PresenceStatus, ServerConnectionState,
    ServerProfile, ServerSnapshot, SnowflakeId, UserSummary, Visibility, VoiceMembership,
};
use crate::ui::components::{
    IconLabel, avatar_with_status, context_menu_button, context_menu_button_loading,
    localized_activity_type, presence_color, presence_label, secondary_tag, status_dot,
    warning_tag,
};
use crate::ui::tokens::{
    CHANNEL_SIDEBAR_WIDTH, HEADER_HEIGHT, POPOVER_WIDTH, SELF_BAR_HEIGHT, tabular_numerals,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    popover::Popover,
    scroll::ScrollableElement as _,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    Anchor, App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px,
};
use rust_i18n::t;
use std::collections::HashMap;

/// Renders the fixed 240px left sidebar containing the channel tree and bottom docks.
pub fn render_channel_sidebar(
    store: &Entity<AppStore>,
    profile: &ServerProfile,
    snap: &ServerSnapshot,
    cx: &App,
) -> impl IntoElement {
    let selected_channel_id = store.read(cx).selected_channel_id();
    let local_voice_ch = snap.local_voice_channel_id();
    let ungrouped_channels = snap.sorted_ungrouped_channels();
    let has_ungrouped = !ungrouped_channels.is_empty();
    let users_by_id = snap.user_index();
    let members_by_channel = snap.voice_members_by_channel();

    v_flex()
        .w(CHANNEL_SIDEBAR_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(cx.theme().sidebar)
        .border_r_1()
        .border_color(cx.theme().border)
        .child(render_server_header(store, profile, snap, cx))
        .child(
            v_flex()
                .flex_1()
                .w_full()
                .px_2()
                .pt_1p5()
                .pb_2()
                .gap_1()
                .overflow_y_scrollbar()
                .children(ungrouped_channels.into_iter().map(|ch| {
                    let members = members_by_channel
                        .get(&ch.id)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    render_channel_block(
                        store,
                        snap,
                        &users_by_id,
                        ch,
                        members,
                        selected_channel_id == Some(ch.id),
                        local_voice_ch == Some(ch.id),
                        cx,
                    )
                }))
                .children(
                    snap.sorted_groups()
                        .into_iter()
                        .enumerate()
                        .map(|(idx, group)| {
                            let gid = group.id;
                            let collapsed = store.read(cx).is_group_collapsed(gid);
                            let group_channels = snap.sorted_channels_in_group(gid);
                            let show_divider = idx > 0 || has_ungrouped;

                            v_flex()
                                .gap_1()
                                .when(show_divider, |col| {
                                    col.mt_1p5()
                                        .pt_2()
                                        .border_t_1()
                                        .border_color(cx.theme().border)
                                })
                                .child(
                                    h_flex()
                                        .id(("group-hdr", gid.raw() as u64))
                                        .px_1()
                                        .py_1()
                                        .gap_1()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_color(cx.theme().muted_foreground)
                                        .hover(|s| s.text_color(cx.theme().sidebar_foreground))
                                        .on_click({
                                            let store = store.clone();
                                            move |_, _, cx| {
                                                with_store(&store, cx, |s, cx| {
                                                    s.toggle_group_collapsed(gid, cx);
                                                });
                                            }
                                        })
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                IconLabel::new(
                                                    if collapsed {
                                                        IconName::ChevronRight
                                                    } else {
                                                        IconName::ChevronDown
                                                    },
                                                    group.name.clone(),
                                                )
                                                .xsmall()
                                                .font_medium(),
                                            ),
                                        )
                                        .when(group.visibility == Visibility::Private, |this| {
                                            this.child(Icon::new(IconName::Lock).xsmall())
                                        }),
                                )
                                .when(!collapsed, |this| {
                                    this.children(group_channels.into_iter().map(|ch| {
                                        let members = members_by_channel
                                            .get(&ch.id)
                                            .map(Vec::as_slice)
                                            .unwrap_or(&[]);
                                        render_channel_block(
                                            store,
                                            snap,
                                            &users_by_id,
                                            ch,
                                            members,
                                            selected_channel_id == Some(ch.id),
                                            local_voice_ch == Some(ch.id),
                                            cx,
                                        )
                                    }))
                                })
                        }),
                ),
        )
        .child(render_self_user_bar(store, snap, cx))
}

// Renders the 48px community header with security badge and server dropdown menu.
fn render_server_header(
    store: &Entity<AppStore>,
    profile: &ServerProfile,
    snap: &ServerSnapshot,
    cx: &App,
) -> impl IntoElement {
    let card_url = profile.card.without_invite().to_canonical_url();
    let has_mgmt = snap.has_any_management_permission();

    h_flex()
        .h(HEADER_HEIGHT)
        .pl_1p5()
        .pr_3()
        .gap_2()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .id("server-header-overview")
                .flex_1()
                .min_w_0()
                .px_1p5()
                .py_1()
                .rounded_md()
                .items_center()
                .gap_1p5()
                .cursor_pointer()
                .hover(|s| s.bg(cx.theme().sidebar_accent))
                .on_click({
                    let store = store.clone();
                    move |_, _, cx| {
                        with_store(&store, cx, |s, cx| s.select_channel(None, cx));
                    }
                })
                .child(
                    div()
                        .min_w_0()
                        .line_height(px(20.))
                        .truncate()
                        .text_sm()
                        .font_semibold()
                        .text_color(cx.theme().sidebar_foreground)
                        .child(snap.server_name.clone()),
                )
                .child(div().flex_shrink_0().child(if profile.card.tls {
                    secondary_tag(t!("app.server_menu.tls_pinned"))
                } else {
                    warning_tag(t!("app.server_menu.plaintext_badge"))
                })),
        )
        .child(
            Popover::new("server-header-menu")
                .anchor(Anchor::TopRight)
                .trigger(
                    Button::new("server-header-menu-btn")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ChevronDown)),
                )
                .content({
                    let store = store.clone();
                    move |state, _, cx| {
                        let popover = cx.entity().clone();
                        let _ = state;
                        v_flex()
                            .w(px(208.))
                            .py_0p5()
                            .gap_1()
                            .child(
                                context_menu_button(
                                    "menu-account-settings",
                                    IconName::User,
                                    t!("app.server_menu.account_settings"),
                                )
                                .ghost()
                                .on_click({
                                    let store = store.clone();
                                    let popover = popover.clone();
                                    move |_, window, cx| {
                                        popover.update(cx, |p, cx| p.dismiss(window, cx));
                                        with_store(&store, cx, |s, cx| {
                                            s.set_overlay(
                                                ActiveOverlay::AccountSettings(
                                                    AccountSettingsTab::Profile,
                                                ),
                                                cx,
                                            );
                                        });
                                    }
                                }),
                            )
                            .when(has_mgmt, |menu| {
                                menu.child(
                                    context_menu_button(
                                        "menu-server-settings",
                                        IconName::Settings2,
                                        t!("app.server_menu.server_settings"),
                                    )
                                    .ghost()
                                    .on_click({
                                        let store = store.clone();
                                        let popover = popover.clone();
                                        move |_, window, cx| {
                                            popover.update(cx, |p, cx| p.dismiss(window, cx));
                                            with_store(&store, cx, |s, cx| {
                                                s.set_overlay(
                                                    ActiveOverlay::ServerSettings(
                                                        ServerSettingsTab::Overview,
                                                    ),
                                                    cx,
                                                );
                                            });
                                        }
                                    }),
                                )
                            })
                            .child(
                                context_menu_button(
                                    "menu-copy-server-card",
                                    IconName::Copy,
                                    t!("app.server_menu.copy_card"),
                                )
                                .ghost()
                                .on_click({
                                    let card_url = card_url.clone();
                                    let popover = popover.clone();
                                    move |_, window, cx| {
                                        popover.update(cx, |p, cx| p.dismiss(window, cx));
                                        AppStore::copy_text(card_url.clone(), window, cx);
                                    }
                                }),
                            )
                            .child(div().my_1().w_full().h(px(1.)).bg(cx.theme().border))
                            .child(
                                context_menu_button_loading(
                                    "menu-logout",
                                    IconName::LogOut,
                                    t!("app.server_menu.logout"),
                                    store.read(cx).is_pending(&PendingOp::Logout),
                                )
                                .ghost()
                                .danger()
                                .on_click({
                                    let store = store.clone();
                                    let popover = popover.clone();
                                    move |_, window, cx| {
                                        popover.update(cx, |p, cx| p.dismiss(window, cx));
                                        with_store(&store, cx, |s, cx| s.logout(window, cx));
                                    }
                                }),
                            )
                    }
                }),
        )
}

// Renders one channel row and (for voice channels) directly expands all active voice members.
#[allow(clippy::too_many_arguments)]
fn render_channel_block(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    users_by_id: &HashMap<SnowflakeId, &UserSummary>,
    channel: &Channel,
    members: &[&VoiceMembership],
    selected: bool,
    local_joined: bool,
    cx: &App,
) -> impl IntoElement {
    let channel_id = channel.id;
    let is_voice = channel.mode == ChannelMode::Voice;
    let members = if is_voice { members } else { &[] };
    let member_count = members.len();
    let is_full = is_voice && member_count >= usize::from(channel.capacity);
    let store_ref = store.read(cx);
    let joining_this = is_voice && store_ref.joining_voice_channel_id() == Some(channel_id);
    let voice_busy = store_ref.is_joining_voice() || store_ref.is_pending(&PendingOp::VoiceLeave);
    let active_sid = store_ref.active_server_id();
    let local_audio = store_ref.local_audio();
    let telemetry = store_ref.telemetry().read(cx);

    let mode_icon = match channel.mode {
        ChannelMode::Voice => IconName::Volume2,
        ChannelMode::Text => IconName::Hash,
        ChannelMode::Announcement => IconName::Megaphone,
    };

    v_flex()
        .gap_0p5()
        .child(
            h_flex()
                .id(("channel-row", channel_id.raw() as u64))
                .px_2()
                .py_1p5()
                .gap_1p5()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .bg(if selected {
                    cx.theme().sidebar_accent
                } else {
                    cx.theme().transparent
                })
                .hover(|s| s.bg(cx.theme().sidebar_accent))
                .on_click({
                    let store = store.clone();
                    move |event, window, cx| {
                        // Single-click previews in the stage; double-click joins/switches voice.
                        if is_voice && event.click_count() >= 2 && !voice_busy {
                            with_store(&store, cx, |s, cx| {
                                s.join_voice_channel(channel_id, window, cx);
                            });
                        } else {
                            with_store(&store, cx, |s, cx| {
                                s.select_channel(Some(channel_id), cx);
                            });
                        }
                    }
                })
                .child(
                    div().flex_1().min_w_0().child(
                        IconLabel::new(mode_icon, channel.name.clone())
                            .small()
                            .icon_color(if local_joined {
                                cx.theme().success
                            } else {
                                cx.theme().muted_foreground
                            })
                            .text_color(if selected || local_joined {
                                cx.theme().sidebar_foreground
                            } else {
                                cx.theme().muted_foreground
                            }),
                    ),
                )
                .when(channel.pinned, |this| {
                    this.child(
                        Icon::new(IconName::Pin)
                            .xsmall()
                            .flex_shrink_0()
                            .text_color(cx.theme().muted_foreground),
                    )
                })
                .when(channel.temporary, |this| {
                    this.child(
                        Icon::new(IconName::Hourglass)
                            .xsmall()
                            .flex_shrink_0()
                            .text_color(cx.theme().muted_foreground),
                    )
                })
                .when(channel.visibility == Visibility::Private, |this| {
                    this.child(
                        Icon::new(IconName::Lock)
                            .xsmall()
                            .flex_shrink_0()
                            .text_color(cx.theme().muted_foreground),
                    )
                })
                .when(is_voice, |this| {
                    if joining_this {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .child(Spinner::new().xsmall().color(cx.theme().primary)),
                        )
                    } else {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .font_features(tabular_numerals())
                                .text_color(if is_full {
                                    cx.theme().danger
                                } else {
                                    cx.theme().muted_foreground
                                })
                                .child(format!("{member_count}/{}", channel.capacity)),
                        )
                    }
                }),
        )
        .when(is_voice && !members.is_empty(), |this| {
            this.child(
                v_flex()
                    .pl_4()
                    .pt_0p5()
                    .gap_0p5()
                    .children(members.iter().map(|membership| {
                        let uid = membership.user_id;
                        let nick = users_by_id
                            .get(&uid)
                            .map(|u| u.nickname.clone())
                            .unwrap_or_else(|| uid.to_string());
                        let is_self = uid == snap.self_state.id;
                        let speaking = local_joined
                            && (telemetry.is_speaking(active_sid, uid)
                                || (is_self && !local_audio.is_mic_muted()));
                        let desktop_audio = local_joined
                            && (telemetry.has_desktop_audio(active_sid, uid)
                                || (is_self && local_audio.local_desktop_audio_sharing));
                        let locally_muted = store_ref.user_audio(uid).locally_muted;

                        // Keep the local user's row persistently highlighted with the same
                        // `sidebar_accent` surface used for active channels and row hover.
                        h_flex()
                            .id(("tree-member-row", uid.raw() as u64))
                            .w_full()
                            .min_w_0()
                            .h(px(30.))
                            .px_2()
                            .gap_2()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(if is_self {
                                cx.theme().sidebar_accent
                            } else {
                                cx.theme().transparent
                            })
                            .hover(|s| s.bg(cx.theme().sidebar_accent))
                            .on_mouse_down(MouseButton::Right, {
                                let store = store.clone();
                                move |event, _, cx| {
                                    cx.stop_propagation();
                                    with_store(&store, cx, |s, cx| {
                                        s.open_member_menu(
                                            MemberContextMenu {
                                                user_id: uid,
                                                position: event.position,
                                                show_directory_details: false,
                                            },
                                            cx,
                                        );
                                    });
                                }
                            })
                            .child(avatar_with_status(&nick, Size::XSmall, None, speaking, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .line_height(px(16.))
                                    .truncate()
                                    .text_xs()
                                    .when(is_self, |d| d.font_semibold())
                                    .text_color(if is_self {
                                        cx.theme().sidebar_foreground
                                    } else {
                                        cx.theme().muted_foreground
                                    })
                                    .child(nick),
                            )
                            .when(desktop_audio, |row| {
                                row.child(
                                    Icon::new(IconName::Monitor)
                                        .xsmall()
                                        .flex_shrink_0()
                                        .text_color(cx.theme().primary),
                                )
                            })
                            .when(!is_self && locally_muted, |row| {
                                row.child(
                                    Icon::new(IconName::VolumeX)
                                        .xsmall()
                                        .flex_shrink_0()
                                        .text_color(cx.theme().danger),
                                )
                            })
                    })),
            )
        })
}

/// Renders the `voice.stats` telemetry diagnostic card for the floating voice bar popover.
pub fn render_voice_stats_card(
    stats: &crate::model::VoiceStats,
    encrypted: bool,
    cx: &App,
) -> gpui_kit::AnyElement {
    let row = |label: SharedString, value: String| {
        h_flex()
            .justify_between()
            .gap_4()
            .text_xs()
            .child(div().text_color(cx.theme().muted_foreground).child(label))
            .child(
                div()
                    .font_semibold()
                    .font_features(tabular_numerals())
                    .child(value),
            )
    };

    v_flex()
        .w(POPOVER_WIDTH)
        .gap_2()
        .child(
            div()
                .text_xs()
                .line_height(px(16.))
                .font_medium()
                .text_color(cx.theme().muted_foreground)
                .pb_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(t!("app.voice.diagnostics_title")),
        )
        .child(row(
            t!("app.voice.latency").into(),
            format!("{} ms", stats.latency_ms),
        ))
        .child(row(
            t!("app.voice.jitter").into(),
            format!("{} ms", stats.jitter_ms),
        ))
        .child(row(
            t!("app.voice.packet_loss").into(),
            format!("{:.1}%", stats.packet_loss_percent),
        ))
        .child(row(
            t!("app.voice.bitrate").into(),
            format!("{:.1} kbps", stats.bitrate_bps as f64 / 1000.0),
        ))
        .child(row(
            t!("app.voice.congestion").into(),
            if stats.congestion_level == CongestionLevel::Overloaded {
                t!("app.voice.congestion_overloaded").to_string()
            } else {
                t!("app.voice.congestion_normal").to_string()
            },
        ))
        .child(row(
            t!("app.voice.encryption").into(),
            if encrypted {
                t!("app.voice.encrypted_aes").to_string()
            } else {
                t!("app.voice.unencrypted_plain").to_string()
            },
        ))
        .into_any_element()
}

// Renders the permanent bottom-left self profile and online status picker trigger.
fn render_self_user_bar(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    cx: &App,
) -> impl IntoElement {
    let self_presence = snap.self_state.presence.clone();
    let subtitle = self_presence
        .activity
        .as_ref()
        .map(|act| {
            format!(
                "{} {}",
                localized_activity_type(&act.activity_type),
                act.name
            )
        })
        .unwrap_or_else(|| presence_label(self_presence.status).to_string());
    let is_private_activity = self_presence
        .activity
        .as_ref()
        .is_some_and(|act| act.privacy == ActivityPrivacy::Private);

    // Constrain the popover trigger wrapper so long activity labels truncate cleanly.
    let trigger_style = {
        let mut wrapper = div().w_full().min_w_0();
        wrapper.style().clone()
    };

    h_flex()
        .h(SELF_BAR_HEIGHT)
        .w_full()
        .px_2()
        .items_center()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(
            Popover::new("self-presence-popover")
                .anchor(Anchor::BottomLeft)
                .trigger_style(trigger_style)
                .trigger(
                    Button::new("self-presence-trigger")
                        .ghost()
                        .w_full()
                        .h(px(44.))
                        .px_2()
                        .justify_start()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .items_center()
                                .gap_2p5()
                                .child(avatar_with_status(
                                    &snap.self_state.nickname,
                                    Size::Size(px(32.)),
                                    Some(self_presence.status),
                                    false,
                                    cx,
                                ))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .w_full()
                                                .line_height(px(20.))
                                                .truncate()
                                                .text_sm()
                                                .font_semibold()
                                                .text_color(cx.theme().sidebar_foreground)
                                                .child(snap.self_state.nickname.clone()),
                                        )
                                        .child(if is_private_activity {
                                            IconLabel::new(IconName::EyeOff, subtitle)
                                                .xsmall()
                                                .color(cx.theme().muted_foreground)
                                                .into_any_element()
                                        } else {
                                            div()
                                                .w_full()
                                                .line_height(px(16.))
                                                .truncate()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(subtitle)
                                                .into_any_element()
                                        }),
                                ),
                        ),
                )
                .content({
                    let store = store.clone();
                    move |_, _, cx| {
                        let current_presence = store
                            .read(cx)
                            .snapshot()
                            .map(|s| s.self_state.presence.clone());
                        let current_status = current_presence
                            .as_ref()
                            .map(|p| p.status)
                            .unwrap_or(PresenceStatus::Online);
                        let detected_activity = current_presence.and_then(|p| p.activity);
                        let ws_syncing = store.read(cx).active_server().is_some_and(|p| {
                            matches!(
                                p.connection,
                                ServerConnectionState::Syncing
                                    | ServerConnectionState::Reconnecting
                            )
                        });
                        let popover = cx.entity().clone();
                        v_flex()
                            .w(px(204.))
                            .py_0p5()
                            .gap_1p5()
                            .child(
                                div()
                                    .px_2p5()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("app.presence.title")),
                            )
                            .child(
                                v_flex().gap_0p5().children(
                                    [
                                        PresenceStatus::Online,
                                        PresenceStatus::Dnd,
                                        PresenceStatus::Afk,
                                        PresenceStatus::Invisible,
                                    ]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(idx, st)| {
                                        let active = current_status == st;
                                        Button::new(("presence-opt", idx))
                                            .map(
                                                |btn| {
                                                    if active {
                                                        btn.secondary()
                                                    } else {
                                                        btn.ghost()
                                                    }
                                                },
                                            )
                                            .w_full()
                                            .h_8()
                                            .px_2p5()
                                            .disabled(ws_syncing)
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(status_dot(
                                                        presence_color(st, cx),
                                                        px(8.),
                                                    ))
                                                    .child(
                                                        div()
                                                            .line_height(px(16.))
                                                            .text_xs()
                                                            .child(presence_label(st)),
                                                    ),
                                            )
                                            .on_click({
                                                let store = store.clone();
                                                let activity = detected_activity.clone();
                                                let popover = popover.clone();
                                                move |_, window, cx| {
                                                    with_store(&store, cx, |s, cx| {
                                                        s.set_presence(
                                                            st,
                                                            activity.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    });
                                                    popover.update(cx, |p, cx| {
                                                        p.dismiss(window, cx);
                                                    });
                                                }
                                            })
                                    }),
                                ),
                            )
                    }
                }),
        )
}
