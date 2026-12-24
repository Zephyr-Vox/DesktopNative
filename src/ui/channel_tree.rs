//! Left 256px navigation sidebar: server header, channel tree with expanded voice
//! members, and self presence/activity bar.

use crate::app::{
    AccountSettingsTab, ActiveOverlay, AppStore, MemberContextMenu, PendingOp, ServerSettingsTab,
    with_store,
};
use crate::ui::components::{
    HoverButtonKind, IconLabel, SpeakingRing, VoiceMemberMuteIcons, avatar_with_status,
    compact_role_tag, format_activity_text, hover_button, hover_context_menu_button, hover_surface,
    lerp_oklab, presence_color, presence_label, server_transport_badge, status_dot,
    voice_member_mute_icons,
};
use crate::ui::tokens::{
    CHANNEL_SIDEBAR_WIDTH, HEADER_HEIGHT, PopoverEnterDirection, SELF_BAR_HEIGHT,
    animate_popover_enter, interactive_hover_bg, interactive_selected_bg, interactive_subtle_bg,
    sidebar_surface_bg, tabular_numerals, ui_px, ui_rem, workspace_divider_border,
};
use client_core::model::{
    ActivityPrivacy, Channel, ChannelMode, PresenceStatus, ServerConnectionState, ServerProfile,
    ServerSnapshot, SnowflakeId, UserSummary, Visibility, VoiceMembership,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, StyledExt as _, ThemeStyled as _, h_flex,
    popover::Popover, scroll::ScrollableElement as _, spinner::Spinner, v_flex,
};
use gpui_kit::{
    Anchor, App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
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
    let wallpaper_opacity = store.read(cx).workspace_background_opacity();
    let local_voice_ch = snap.local_voice_channel_id();
    let ungrouped_channels = snap.sorted_ungrouped_channels();
    let has_ungrouped = !ungrouped_channels.is_empty();
    let users_by_id = snap.user_index();
    let members_by_channel = snap.voice_members_by_channel();

    v_flex()
        .w(CHANNEL_SIDEBAR_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(sidebar_surface_bg(wallpaper_opacity, cx))
        .border_r_1()
        .border_color(workspace_divider_border(wallpaper_opacity, cx))
        .child(render_server_header(store, profile, snap, cx))
        .child(
            v_flex()
                .flex_1()
                .w_full()
                .p_2()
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
                                    // `gap_1` (4px) + `mt_1` (4px) = 8px above the divider, matching
                                    // `p_2` (8px) at the top of the list and `pt_2` (8px) below it.
                                    col.mt_1().pt_2().border_t_1().border_color(
                                        workspace_divider_border(wallpaper_opacity, cx),
                                    )
                                })
                                .child({
                                    let hdr_id = ("group-hdr", gid.raw() as u64);
                                    let group_name = group.name.clone();
                                    let group_private = group.visibility == Visibility::Private;
                                    let store = store.clone();
                                    hover_surface(hdr_id, move |t, cx| {
                                        h_flex()
                                            .id(hdr_id)
                                            .px_1()
                                            .py_1()
                                            .gap_1()
                                            .items_center()
                                            .cursor_pointer()
                                            .text_color(lerp_oklab(
                                                cx.theme().muted_foreground,
                                                cx.theme().sidebar_foreground,
                                                t,
                                            ))
                                            .on_click(move |_, _, cx| {
                                                with_store(&store, cx, |s, cx| {
                                                    s.toggle_group_collapsed(gid, cx);
                                                });
                                            })
                                            .child(
                                                div().flex_1().min_w_0().child(
                                                    IconLabel::new(
                                                        if collapsed {
                                                            IconName::ChevronRight
                                                        } else {
                                                            IconName::ChevronDown
                                                        },
                                                        group_name,
                                                    )
                                                    .xsmall()
                                                    .font_medium(),
                                                ),
                                            )
                                            .when(group_private, |this| {
                                                this.child(Icon::new(IconName::Lock).xsmall())
                                            })
                                    })
                                })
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
    let wallpaper_opacity = store.read(cx).workspace_background_opacity();
    let has_wallpaper = wallpaper_opacity.is_some();

    h_flex()
        .h(HEADER_HEIGHT)
        .px_2()
        .gap_1p5()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(workspace_divider_border(wallpaper_opacity, cx))
        .child({
            let server_name = snap.server_name.clone();
            let card = profile.card.clone();
            let store = store.clone();
            hover_surface("server-header-overview", move |t, cx| {
                h_flex()
                    .id("server-header-overview")
                    .flex_1()
                    .min_w_0()
                    .h_7()
                    .px_1p5()
                    .rounded_md()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .bg(lerp_oklab(
                        cx.theme().transparent,
                        interactive_hover_bg(has_wallpaper, cx),
                        t,
                    ))
                    .on_click(move |_, _, cx| {
                        with_store(&store, cx, |s, cx| s.select_channel(None, cx));
                    })
                    .child(
                        div()
                            .min_w_0()
                            .line_height(ui_rem(20.))
                            .truncate()
                            .text_sm()
                            .font_semibold()
                            .text_color(cx.theme().sidebar_foreground)
                            .child(server_name),
                    )
                    .child(div().flex_shrink_0().child(server_transport_badge(&card)))
            })
        })
        .child(
            Popover::new("server-header-menu")
                .anchor(Anchor::TopRight)
                .appearance(false)
                .trigger(hover_button(
                    "server-header-menu-btn",
                    HoverButtonKind::Ghost,
                    |btn| btn.small().size_7().icon(Icon::new(IconName::ChevronDown)),
                ))
                .content({
                    let store = store.clone();
                    move |state, _, cx| {
                        let popover = cx.entity().clone();
                        let _ = state;
                        let logout_loading = store.read(cx).is_pending(&PendingOp::Logout);
                        let surface = v_flex().popover_style(cx).p_3().child(
                            v_flex()
                                .w(ui_rem(208.))
                                .py_0p5()
                                .gap_1()
                                .child(hover_context_menu_button(
                                    "menu-account-settings",
                                    HoverButtonKind::Ghost,
                                    IconName::User,
                                    t!("app.server_menu.account_settings"),
                                    false,
                                    {
                                        let store = store.clone();
                                        let popover = popover.clone();
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                popover.update(cx, |p, cx| p.dismiss(window, cx));
                                                with_store(&store, cx, |s, cx| {
                                                    s.set_overlay(
                                                        ActiveOverlay::AccountSettings(
                                                            AccountSettingsTab::Profile,
                                                        ),
                                                        cx,
                                                    );
                                                });
                                            })
                                        }
                                    },
                                ))
                                .when(has_mgmt, |menu| {
                                    menu.child(hover_context_menu_button(
                                        "menu-server-settings",
                                        HoverButtonKind::Ghost,
                                        IconName::Settings2,
                                        t!("app.server_menu.server_settings"),
                                        false,
                                        {
                                            let store = store.clone();
                                            let popover = popover.clone();
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    popover
                                                        .update(cx, |p, cx| p.dismiss(window, cx));
                                                    with_store(&store, cx, |s, cx| {
                                                        s.set_overlay(
                                                            ActiveOverlay::ServerSettings(
                                                                ServerSettingsTab::Overview,
                                                            ),
                                                            cx,
                                                        );
                                                    });
                                                })
                                            }
                                        },
                                    ))
                                })
                                .child(hover_context_menu_button(
                                    "menu-copy-server-card",
                                    HoverButtonKind::Ghost,
                                    IconName::Copy,
                                    t!("app.server_menu.copy_card"),
                                    false,
                                    {
                                        let card_url = card_url.clone();
                                        let popover = popover.clone();
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                popover.update(cx, |p, cx| p.dismiss(window, cx));
                                                AppStore::copy_text(card_url.clone(), window, cx);
                                            })
                                        }
                                    },
                                ))
                                .child(div().my_1().w_full().h(px(1.)).bg(cx.theme().border))
                                .child(hover_context_menu_button(
                                    "menu-logout",
                                    HoverButtonKind::Danger,
                                    IconName::LogOut,
                                    t!("app.server_menu.logout"),
                                    logout_loading,
                                    {
                                        let store = store.clone();
                                        let popover = popover.clone();
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                popover.update(cx, |p, cx| p.dismiss(window, cx));
                                                with_store(&store, cx, |s, cx| {
                                                    s.logout(window, cx)
                                                });
                                            })
                                        }
                                    },
                                )),
                        );
                        animate_popover_enter(
                            "server-header-menu-enter",
                            PopoverEnterDirection::Down,
                            surface,
                            cx,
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
    let has_wallpaper = store_ref.has_workspace_background();
    let telemetry = store_ref.telemetry().read(cx);

    let mode_icon = match channel.mode {
        ChannelMode::Voice => IconName::Volume2,
        ChannelMode::Text => IconName::Hash,
        ChannelMode::Announcement => IconName::Megaphone,
    };

    v_flex()
        .gap_0p5()
        .child({
            let row_id = ("channel-row", channel_id.raw() as u64);
            let channel_name = channel.name.clone();
            let channel_pinned = channel.pinned;
            let channel_temporary = channel.temporary;
            let channel_private = channel.visibility == Visibility::Private;
            let channel_capacity = channel.capacity;
            let store = store.clone();
            hover_surface(row_id, move |t, cx| {
                h_flex()
                    .id(row_id)
                    .px_2()
                    .py_1p5()
                    .gap_1p5()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if selected {
                        interactive_selected_bg(has_wallpaper, cx)
                    } else {
                        lerp_oklab(
                            cx.theme().transparent,
                            interactive_hover_bg(has_wallpaper, cx),
                            t,
                        )
                    })
                    .on_click(move |event, window, cx| {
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
                    })
                    .child(
                        div().flex_1().min_w_0().child(
                            IconLabel::new(mode_icon, channel_name)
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
                    .when(channel_pinned, |this| {
                        this.child(
                            Icon::new(IconName::Pin)
                                .xsmall()
                                .flex_shrink_0()
                                .text_color(cx.theme().muted_foreground),
                        )
                    })
                    .when(channel_temporary, |this| {
                        this.child(
                            Icon::new(IconName::Hourglass)
                                .xsmall()
                                .flex_shrink_0()
                                .text_color(cx.theme().muted_foreground),
                        )
                    })
                    .when(channel_private, |this| {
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
                                    .child(format!("{member_count}/{channel_capacity}")),
                            )
                        }
                    })
            })
            .enabled(!selected)
        })
        .when(is_voice && !members.is_empty(), |this| {
            this.child(
                v_flex()
                    .pl_4()
                    .pt_0p5()
                    .gap_0p5()
                    .children(members.iter().map(|membership| {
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
                        let self_server_desktop_muted =
                            is_self && snap.is_self_server_muted_desktop();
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
                        let desktop_audio = local_joined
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

                        // Keep the local user's row subtly tinted below hover/selected state
                        // layers so it stays identifiable without competing with the active channel.
                        let row_id = ("tree-member-row", uid.raw() as u64);
                        let store_left = store.clone();
                        let store_right = store.clone();
                        hover_surface(row_id, move |t, cx| {
                            h_flex()
                                .id(row_id)
                                .w_full()
                                .min_w_0()
                                .h(ui_rem(30.))
                                .px_2()
                                .gap_2()
                                .items_center()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(if is_self {
                                    lerp_oklab(
                                        interactive_subtle_bg(has_wallpaper, cx),
                                        interactive_hover_bg(has_wallpaper, cx),
                                        t,
                                    )
                                } else {
                                    lerp_oklab(
                                        cx.theme().transparent,
                                        interactive_hover_bg(has_wallpaper, cx),
                                        t,
                                    )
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
                                .child(
                                    avatar_with_status(
                                        &nick,
                                        avatar_image,
                                        Size::XSmall,
                                        None,
                                        speaking_ring,
                                        cx,
                                    )
                                    .speaking_id(("tree-member-avatar", uid.raw() as u64)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .line_height(ui_rem(16.))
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
                                        Icon::new(if desktop_muted {
                                            IconName::MonitorOff
                                        } else {
                                            IconName::Monitor
                                        })
                                        .xsmall()
                                        .flex_shrink_0()
                                        .text_color(
                                            if desktop_muted {
                                                cx.theme().danger
                                            } else {
                                                cx.theme().primary
                                            },
                                        ),
                                    )
                                })
                                .when_some(voice_member_mute_icons(mute_icons, cx), |row, icons| {
                                    row.child(icons)
                                })
                        })
                        .enabled(!is_self)
                    })),
            )
        })
}

// Renders the permanent bottom-left self profile and online status picker trigger.
fn render_self_user_bar(
    store: &Entity<AppStore>,
    snap: &ServerSnapshot,
    cx: &App,
) -> impl IntoElement {
    let self_presence = snap.self_state.presence.clone();
    let store_ref = store.read(cx);
    let self_avatar = store_ref.avatar_source(snap.self_state.avatar.as_deref());
    let self_role = snap.user_primary_role(snap.self_state.id);
    let subtitle = self_presence
        .activity
        .as_ref()
        .map(|act| format_activity_text(&act.activity_type, &act.name, " "))
        .unwrap_or_else(|| presence_label(self_presence.status).to_string());
    let is_private_activity = self_presence
        .activity
        .as_ref()
        .is_some_and(|act| act.privacy == ActivityPrivacy::Private);

    // Constrain the popover trigger wrapper so long activity labels truncate cleanly.
    let trigger_style = {
        let mut wrapper = div().size_full().min_w_0();
        wrapper.style().clone()
    };

    let wallpaper_opacity = store_ref.workspace_background_opacity();
    h_flex()
        .h(SELF_BAR_HEIGHT)
        .w_full()
        .p(ui_rem(5.))
        .items_center()
        .border_t_1()
        .border_color(workspace_divider_border(wallpaper_opacity, cx))
        .child(
            Popover::new("self-presence-popover")
                .anchor(Anchor::BottomLeft)
                .appearance(false)
                .trigger_style(trigger_style)
                .trigger({
                    let trigger_body = h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_2p5()
                        .child(avatar_with_status(
                            &snap.self_state.nickname,
                            self_avatar,
                            Size::Size(ui_px(32., cx)),
                            Some(self_presence.status),
                            SpeakingRing::None,
                            cx,
                        ))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .min_w_0()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .line_height(ui_rem(20.))
                                                .truncate()
                                                .text_sm()
                                                .font_semibold()
                                                .text_color(cx.theme().sidebar_foreground)
                                                .child(snap.self_state.nickname.clone()),
                                        )
                                        .when_some(self_role, |row, role| {
                                            row.child(
                                                compact_role_tag(
                                                    &role.key,
                                                    role.display_name.clone(),
                                                )
                                                .flex_shrink_0(),
                                            )
                                        }),
                                )
                                .child(if is_private_activity {
                                    IconLabel::new(IconName::EyeOff, subtitle)
                                        .xsmall()
                                        .color(cx.theme().muted_foreground)
                                        .into_any_element()
                                } else {
                                    div()
                                        .w_full()
                                        .line_height(ui_rem(16.))
                                        .truncate()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(subtitle)
                                        .into_any_element()
                                }),
                        );
                    hover_button(
                        "self-presence-trigger",
                        HoverButtonKind::Ghost,
                        move |btn| btn.size_full().px_2().justify_start().child(trigger_body),
                    )
                })
                .content({
                    let store = store.clone();
                    move |_, _, cx| {
                        let current_status = store
                            .read(cx)
                            .snapshot()
                            .map(|s| s.self_state.presence.status)
                            .unwrap_or(PresenceStatus::Online);
                        let ws_syncing = store.read(cx).active_server().is_some_and(|p| {
                            matches!(
                                p.connection,
                                ServerConnectionState::Syncing
                                    | ServerConnectionState::Reconnecting
                            )
                        });
                        let current_privacy = store.read(cx).activity_privacy();
                        let popover = cx.entity().clone();
                        let surface = v_flex().popover_style(cx).p_3().child(
                            v_flex()
                                .w(ui_rem(212.))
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
                                        .map(
                                            |(idx, st)| {
                                                let active = current_status == st;
                                                let row = h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(status_dot(
                                                        presence_color(st, cx),
                                                        ui_rem(8.),
                                                    ))
                                                    .child(
                                                        div()
                                                            .line_height(ui_rem(16.))
                                                            .text_xs()
                                                            .child(presence_label(st)),
                                                    );
                                                let store = store.clone();
                                                let popover = popover.clone();
                                                hover_button(
                                                    ("presence-opt", idx),
                                                    if active {
                                                        HoverButtonKind::Secondary
                                                    } else {
                                                        HoverButtonKind::Ghost
                                                    },
                                                    move |btn| {
                                                        btn.w_full()
                                                            .h_8()
                                                            .px_2p5()
                                                            .child(row)
                                                            .on_click(move |_, window, cx| {
                                                                with_store(&store, cx, |s, cx| {
                                                                    s.set_presence_status(
                                                                        st, window, cx,
                                                                    );
                                                                });
                                                                popover.update(cx, |p, cx| {
                                                                    p.dismiss(window, cx);
                                                                });
                                                            })
                                                    },
                                                )
                                                .disabled(ws_syncing)
                                            },
                                        ),
                                    ),
                                )
                                .child(div().w_full().h(px(1.)).bg(cx.theme().border))
                                .child(
                                    div()
                                        .px_2p5()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!("app.presence.activity_privacy")),
                                )
                                .child(
                                    v_flex().gap_0p5().children(
                                        [
                                            (
                                                ActivityPrivacy::Public,
                                                IconName::Globe,
                                                t!("app.presence.privacy_public"),
                                            ),
                                            (
                                                ActivityPrivacy::Private,
                                                IconName::EyeOff,
                                                t!("app.presence.privacy_private"),
                                            ),
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .map(
                                            |(idx, (priv_opt, icon, label))| {
                                                let active = current_privacy == priv_opt;
                                                let store = store.clone();
                                                let popover = popover.clone();
                                                hover_button(
                                                    ("presence-privacy-opt", idx),
                                                    if active {
                                                        HoverButtonKind::Secondary
                                                    } else {
                                                        HoverButtonKind::Ghost
                                                    },
                                                    move |btn| {
                                                        btn.w_full()
                                                            .h_8()
                                                            .px_2p5()
                                                            .child(
                                                                h_flex()
                                                                    .w_full()
                                                                    .items_center()
                                                                    .gap_2()
                                                                    .child(Icon::new(icon).xsmall())
                                                                    .child(
                                                                        div()
                                                                            .line_height(ui_rem(
                                                                                16.,
                                                                            ))
                                                                            .text_xs()
                                                                            .child(label),
                                                                    ),
                                                            )
                                                            .on_click(move |_, window, cx| {
                                                                with_store(&store, cx, |s, cx| {
                                                                    s.set_activity_privacy(
                                                                        priv_opt, cx,
                                                                    );
                                                                });
                                                                popover.update(cx, |p, cx| {
                                                                    p.dismiss(window, cx);
                                                                });
                                                            })
                                                    },
                                                )
                                            },
                                        ),
                                    ),
                                ),
                        );
                        animate_popover_enter(
                            "self-presence-popover-enter",
                            PopoverEnterDirection::Up,
                            surface,
                            cx,
                        )
                    }
                }),
        )
}
