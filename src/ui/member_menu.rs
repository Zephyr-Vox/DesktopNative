//! Cursor-anchored right-click member context menu and per-peer local audio mix sliders.

use crate::app::{AppStore, MemberContextMenu, PendingOp, with_store};
use crate::ui::components::{
    HoverButtonKind, IconLabel, SpeakingRing, avatar_with_status, compact_role_tag,
    format_activity_text, hover_button, hover_context_menu_button, presence_label,
    volume_slider_header_with_action,
};
use crate::ui::dialogs::{
    open_assign_role_dialog, open_confirm_dialog, open_member_mute_dialog,
    open_rename_member_dialog,
};
use crate::ui::tokens::POPOVER_WIDTH;
use client_core::model::{
    ActivityPrivacy, AuthSource, LocalInputMode, MAX_AUDIO_VOLUME_PERCENT, Permission, ScopeRef,
    ServerSnapshot, SnowflakeId,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, StyledExt as _, ThemeStyled as _, h_flex,
    slider::{Slider, SliderEvent, SliderState},
    v_flex,
};
use gpui_kit::{
    Anchor, App, AppContext as _, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, Subscription, Window, anchored, deferred, div,
    prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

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
                .max(MAX_AUDIO_VOLUME_PERCENT)
                .step(1.0)
                .default_value(mix.mic_volume)
        });
        let desktop = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(MAX_AUDIO_VOLUME_PERCENT)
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

    let all_muted = mix.is_all_muted();
    let mic_muted = mix.is_mic_muted();
    let desktop_muted = mix.is_desktop_muted();

    let mic_mute_btn = hover_button(
        (id_prefix, user_id.raw() as u64 * 10 + 1),
        if mic_muted {
            HoverButtonKind::Danger
        } else {
            HoverButtonKind::Ghost
        },
        {
            let store = store.clone();
            move |btn| {
                btn.xsmall()
                    .h(px(20.))
                    .w(px(20.))
                    .p_0()
                    .accessibility_label(if mic_muted {
                        t!("app.voice.local_unmute_user")
                    } else {
                        t!("app.voice.local_mute_user")
                    })
                    .icon(
                        Icon::new(if mic_muted {
                            IconName::MicOff
                        } else {
                            IconName::Mic
                        })
                        .xsmall(),
                    )
                    .on_click(move |_, _, cx| {
                        with_store(&store, cx, |s, cx| {
                            s.update_user_audio(user_id, |a| a.toggle_mic_muted(), cx);
                        });
                    })
            }
        },
    );

    let desktop_mute_btn = hover_button(
        (id_prefix, user_id.raw() as u64 * 10 + 2),
        if desktop_muted {
            HoverButtonKind::Danger
        } else {
            HoverButtonKind::Ghost
        },
        {
            let store = store.clone();
            move |btn| {
                btn.xsmall()
                    .h(px(20.))
                    .w(px(20.))
                    .p_0()
                    .accessibility_label(if desktop_muted {
                        t!("app.voice.local_unmute_user")
                    } else {
                        t!("app.voice.local_mute_user")
                    })
                    .icon(
                        Icon::new(if desktop_muted {
                            IconName::VolumeX
                        } else {
                            IconName::Volume2
                        })
                        .xsmall(),
                    )
                    .on_click(move |_, _, cx| {
                        with_store(&store, cx, |s, cx| {
                            s.update_user_audio(user_id, |a| a.toggle_desktop_muted(), cx);
                        });
                    })
            }
        },
    );

    v_flex()
        .gap_3()
        .child(
            v_flex()
                .gap_1p5()
                .child(volume_slider_header_with_action(
                    t!("app.voice.local_mic_volume"),
                    mix.mic_volume,
                    true,
                    mic_mute_btn,
                    cx,
                ))
                .child(Slider::new(&mic_slider).horizontal()),
        )
        .child(
            v_flex()
                .gap_1p5()
                .child(volume_slider_header_with_action(
                    t!("app.voice.local_desktop_volume"),
                    mix.desktop_volume,
                    true,
                    desktop_mute_btn,
                    cx,
                ))
                .child(Slider::new(&desktop_slider).horizontal()),
        )
        .child(hover_button(
            (id_prefix, user_id.raw() as u64 * 10 + 5),
            if all_muted {
                HoverButtonKind::Danger
            } else {
                HoverButtonKind::Outline
            },
            {
                let store = store.clone();
                move |btn| {
                    btn.w_full()
                        .h_8()
                        .px_2p5()
                        .accessibility_label(if all_muted {
                            t!("app.voice.local_unmute_user")
                        } else {
                            t!("app.voice.local_mute_user")
                        })
                        .child(
                            h_flex()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .child(
                                    Icon::new(if all_muted {
                                        IconName::VolumeX
                                    } else {
                                        IconName::Volume2
                                    })
                                    .small()
                                    .flex_shrink_0(),
                                )
                                .child(div().line_height(px(16.)).text_xs().child(if all_muted {
                                    t!("app.voice.local_unmute_user")
                                } else {
                                    t!("app.voice.local_mute_user")
                                })),
                        )
                        .on_click(move |_, _, cx| {
                            with_store(&store, cx, |s, cx| {
                                s.update_user_audio(user_id, |a| a.toggle_all_muted(), cx);
                            });
                        })
                }
            },
        ))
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
    let is_private_act = presence
        .activity
        .as_ref()
        .is_some_and(|a| a.privacy == ActivityPrivacy::Private);
    let act_text = presence
        .activity
        .as_ref()
        .map(|a| format_activity_text(&a.activity_type, &a.name, " · "));

    let voice_channel = snap.user_voice_channel(uid);
    let local_voice_ch = snap.local_voice_channel_id();
    let same_local_voice = voice_channel.is_some_and(|ch| local_voice_ch == Some(ch.id));
    let store_ref = store.read(cx);
    let avatar_name = if is_self {
        snap.self_state.avatar.as_deref()
    } else {
        user.and_then(|u| u.avatar.as_deref())
    };
    let avatar_image = store_ref.avatar_source(avatar_name);
    let active_sid = store_ref.active_server_id();
    let local_audio = store_ref.local_audio().clone();
    let mix = store_ref.user_audio(uid);
    let self_server_voice_muted = is_self && snap.is_self_server_muted_voice();
    let is_ptt_speaking = is_self
        && local_audio.input_mode == LocalInputMode::PushToTalk
        && store_ref.is_ptt_active()
        && !local_audio.is_mic_muted()
        && !self_server_voice_muted;
    let telemetry = store_ref.telemetry().read(cx);
    let speaking = same_local_voice
        && !self_server_voice_muted
        && (telemetry.is_speaking(active_sid, uid) || is_ptt_speaking);
    let speaking_ring = if !speaking {
        SpeakingRing::None
    } else if !is_self && mix.is_mic_muted() {
        SpeakingRing::Muted
    } else {
        SpeakingRing::Active {
            level: telemetry.speaking_level_for(active_sid, uid, is_self),
        }
    };
    let voice_ch_info = voice_channel.map(|ch| (ch.id, ch.name.clone()));

    let show_audio_controls = !is_self && same_local_voice;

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

    let can_read_users = !is_self && snap.has_server_perm(Permission::UserRead);
    let target_detail = if can_read_users {
        store.read(cx).cached_user_detail(uid).cloned()
    } else {
        None
    };
    let target_detail_unknown = can_read_users && target_detail.is_none();
    let member_busy = store.read(cx).is_pending(&PendingOp::MemberAction(uid));
    let target_is_owner = snap
        .user_by_id(uid)
        .is_some_and(|u| u.server_role_keys.iter().any(|r| r == "owner"))
        || target_detail
            .as_ref()
            .is_some_and(|u| u.roles.iter().any(|r| r == "owner"));
    let primary_role = snap
        .user_primary_role(uid)
        .map(|role| (role.key.clone(), role.display_name.clone()));
    let target_is_banned = target_detail.as_ref().is_some_and(|u| u.banned);

    let target_is_zephyrpass = target_detail
        .as_ref()
        .is_some_and(|u| u.auth_source == AuthSource::ZephyrPass);

    let can_rename_member =
        !is_self && !target_is_zephyrpass && snap.has_server_perm(Permission::UserUpdate);
    let can_assign_role = !is_self
        && !target_detail_unknown
        && !target_is_owner
        && snap.has_server_perm(Permission::RoleManage);
    let can_mute_member = !is_self
        && !target_detail_unknown
        && !target_is_owner
        && snap.has_server_perm(Permission::MemberMute);
    let kick_channel_id = voice_ch_info.as_ref().map(|(ch_id, _)| *ch_id);
    let can_kick_member = !is_self
        && !target_detail_unknown
        && !target_is_owner
        && kick_channel_id
            .is_some_and(|ch_id| snap.has_channel_perm(ch_id, Permission::MemberKick));
    let can_ban_member = !is_self
        && !target_detail_unknown
        && !target_is_owner
        && snap.has_server_perm(Permission::UserUpdate);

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
    let nick_for_kick = nick.clone();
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
                        // Guard against same-event dismissal when clicking a different
                        // member row already opened a replacement menu at `event.position`.
                        if matches!(event.button, MouseButton::Left | MouseButton::Right)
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
                                avatar_image.clone(),
                                Size::Size(px(36.)),
                                Some(status),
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
                                                    .line_height(px(20.))
                                                    .truncate()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .child(nick),
                                            )
                                            .when_some(
                                                primary_role.clone(),
                                                |row, (role_key, role_name)| {
                                                    row.child(
                                                        compact_role_tag(&role_key, role_name)
                                                            .flex_shrink_0(),
                                                    )
                                                },
                                            ),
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
                            .gap_2p5()
                            .child(
                                avatar_with_status(
                                    &nick,
                                    avatar_image,
                                    Size::Small,
                                    None,
                                    speaking_ring,
                                    cx,
                                )
                                .speaking_id(("member-menu-avatar", uid.raw() as u64)),
                            )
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
                                                    .line_height(px(20.))
                                                    .truncate()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .child(nick),
                                            )
                                            .when_some(
                                                primary_role.clone(),
                                                |row, (role_key, role_name)| {
                                                    row.child(
                                                        compact_role_tag(&role_key, role_name)
                                                            .flex_shrink_0(),
                                                    )
                                                },
                                            ),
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
                    })
                    .when_some(act_text, |card, text| {
                        card.child(if is_private_act {
                            IconLabel::new(IconName::EyeOff, text)
                                .xsmall()
                                .color(cx.theme().muted_foreground)
                                .no_truncate()
                                .into_any_element()
                        } else {
                            div()
                                .line_height(px(16.))
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(text)
                                .into_any_element()
                        })
                    })
                    .when(menu.show_directory_details, |card| {
                        card.when_some(voice_ch_info, |card, (ch_id, ch_name)| {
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
                                            .child(hover_button(
                                                ("ctx-jump-ch", ch_id.raw() as u64),
                                                HoverButtonKind::Outline,
                                                move |btn| {
                                                    btn.xsmall()
                                                        .px_2()
                                                        .flex_shrink_0()
                                                        .label(t!("app.members.jump_to_channel"))
                                                        .on_click(move |_, _, cx| {
                                                            with_store(&store_jump, cx, |s, cx| {
                                                                s.close_member_menu(cx);
                                                                s.select_channel(Some(ch_id), cx);
                                                            });
                                                        })
                                                },
                                            )),
                                    ),
                            )
                        })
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
                                    list.child(hover_context_menu_button(
                                        "ctx-rename-member",
                                        HoverButtonKind::Ghost,
                                        IconName::Pencil,
                                        t!("app.members.rename_action"),
                                        false,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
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
                                            })
                                        },
                                    ))
                                })
                                .when(can_assign_role, |list| {
                                    list.child(hover_context_menu_button(
                                        "ctx-assign-role",
                                        HoverButtonKind::Ghost,
                                        IconName::Shield,
                                        t!("app.members.assign_role_action"),
                                        false,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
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
                                            })
                                        },
                                    ))
                                })
                                .when(can_mute_member, |list| {
                                    list.child(hover_context_menu_button(
                                        "ctx-mute-member",
                                        HoverButtonKind::Ghost,
                                        IconName::MicOff,
                                        t!("app.members.mute_action"),
                                        false,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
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
                                            })
                                        },
                                    ))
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
                                .when_some(
                                    kick_channel_id.filter(|_| can_kick_member),
                                    |list, kick_ch_id| {
                                        list.child(hover_context_menu_button(
                                            "ctx-kick-member",
                                            HoverButtonKind::Ghost,
                                            IconName::UserMinus,
                                            t!("app.server_settings.members.kick"),
                                            member_busy,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    with_store(&store_kick, cx, |s, cx| {
                                                        s.close_member_menu(cx);
                                                    });
                                                    let store_confirm = store_kick.clone();
                                                    open_confirm_dialog(
                                                        store_kick.clone(),
                                                        PendingOp::MemberAction(uid),
                                                        "ctx-confirm-kick",
                                                        t!("app.confirm.kick_member_title"),
                                                        Some(nick_for_kick.clone().into()),
                                                        t!("app.confirm.kick_member_desc"),
                                                        t!("app.server_settings.members.kick"),
                                                        move |window, cx| {
                                                            with_store(
                                                                &store_confirm,
                                                                cx,
                                                                |s, cx| {
                                                                    s.kick_channel_member(
                                                                        kick_ch_id, uid, true,
                                                                        window, cx,
                                                                    );
                                                                },
                                                            );
                                                        },
                                                        window,
                                                        cx,
                                                    );
                                                })
                                            },
                                        ))
                                    },
                                )
                                .when(can_ban_member, |list| {
                                    list.child(
                                        hover_context_menu_button(
                                            "ctx-ban-member",
                                            HoverButtonKind::Ghost,
                                            IconName::Ban,
                                            if target_is_banned {
                                                t!("app.server_settings.members.unban")
                                            } else {
                                                t!("app.server_settings.members.ban")
                                            },
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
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
                                                                            uid, true, true,
                                                                            window, cx,
                                                                        );
                                                                    },
                                                                );
                                                            },
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                })
                                            },
                                        )
                                        .disabled(member_busy),
                                    )
                                }),
                        )
                    }),
            ),
    )
    .with_priority(1)
}
