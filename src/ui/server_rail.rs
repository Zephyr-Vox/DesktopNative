//! Far-left 64px server switcher rail for client-local multi-community navigation.

use crate::app::{
    ActiveOverlay, AppSettingsTab, AppStore, PendingOp, ServerContextMenu, with_store,
};
use crate::ui::components::{
    HoverButtonKind, IconLabel, hover_button, hover_context_menu_button, hover_surface,
    inline_notice, lerp_oklab, server_icon_view, server_transport_badge, user_avatar,
};
use crate::ui::dialogs::{open_confirm_dialog, open_edit_server_dialog};
use crate::ui::tokens::{POPOVER_WIDTH, SERVER_RAIL_WIDTH, secondary_surface_hover, ui_px, ui_rem};
use client_core::model::{
    CloudSyncPhase, DEFAULT_ZEPHYRPASS_ISSUER, ServerConnectionState, ZephyrPassSessionSummary,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, StyledExt as _, ThemeMode, ThemeStyled as _,
    h_flex, scroll::ScrollableElement as _, spinner::Spinner, tooltip::Tooltip, v_flex,
};
use gpui_kit::{
    Anchor, App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Rems, StatefulInteractiveElement as _, Styled as _, Window, anchored, deferred, div,
    prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Square server tile dimension (`40x40px` at 100%); paired with the concentric `2px` gap and
/// `2px` ring stroke (`48x48px` outer slot), leaving symmetric `~8px` horizontal margins inside
/// the `64px` rail.
const RAIL_SERVER_TILE_SIZE: Rems = ui_rem(40.);

/// Icon glyph size (`20px` at 100%) inside the `40x40px` Add Server button (`1:2` proportion).
const RAIL_ADD_ICON_SIZE: Rems = ui_rem(20.);

/// Square hitbox dimension (`44x44px` at 100%) for bottom rail tool buttons, leaving symmetric
/// `~10px` horizontal margins inside the `64px` rail.
const RAIL_TOOL_SIZE: Rems = ui_rem(44.);

/// Icon glyph size (`22px` at 100%) inside `44x44px` bottom rail tool buttons (`1:2` proportion).
const RAIL_TOOL_ICON_SIZE: Rems = ui_rem(22.);

/// Circular ZephyrPass avatar diameter (`34px` at 100%) inside its `44x44px` rail tool button.
const RAIL_AVATAR_SIZE_PX: f32 = 34.;

/// Vertical edge padding (`8px` at 100%) for the scrollable server list, matching the `~8px`
/// horizontal inset of `48x48px` outer server rings.
const RAIL_TOP_PADDING: Rems = ui_rem(8.);

/// Vertical edge padding (`10px` at 100%) above and below the bottom tool strip, matching the
/// `~10px` horizontal inset of `44x44px` bottom tool buttons.
const RAIL_BOTTOM_PADDING: Rems = ui_rem(10.);

/// Vertical gap (`4px` at 100%) between `48x48px` server ring slots (`12px` core-to-core).
const RAIL_SERVER_GAP: Rems = ui_rem(4.);

/// Vertical gap (`6px` at 100%) between `44x44px` bottom rail tool buttons.
const RAIL_TOOL_GAP: Rems = ui_rem(6.);

/// Width of the bottom-left ZephyrPass account popover (`256px` at 100%).
const ZEPHYRPASS_POPOVER_WIDTH: Rems = ui_rem(256.);

/// Renders the fixed 64px server switcher rail on the far left of the window.
pub fn render_server_rail(store: &Entity<AppStore>, window: &Window, cx: &App) -> impl IntoElement {
    let state = store.read(cx);
    let servers = state.servers().to_vec();
    let active_id = state.active_server_id().to_string();
    #[cfg(feature = "mock-runtime")]
    let debug_open = state.debug_panel_open();
    #[cfg(feature = "mock-runtime")]
    let has_debug = state.has_debug_controls();
    let theme_mode = state.theme_mode();
    let has_ready_update = state.update_state().ready_version().is_some();

    let next_theme = match theme_mode {
        ThemeMode::Dark => ThemeMode::Light,
        ThemeMode::Light => ThemeMode::Dark,
    };
    let theme_icon = match theme_mode {
        ThemeMode::Dark => IconName::Sun,
        ThemeMode::Light => IconName::Moon,
    };

    v_flex()
        .w(SERVER_RAIL_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(cx.theme().title_bar)
        .border_r_1()
        .border_color(cx.theme().border)
        .child(
            // Scrollable server list: uses native GPUI `overflow_y_scroll()` without an overlaid
            // scrollbar wrapper so the narrow 64px rail keeps identical horizontal centering to
            // the bottom tool strip while still scrolling smoothly with wheel/trackpad input.
            div()
                .id("server-rail-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .child(
                    v_flex()
                        .w_full()
                        .py(RAIL_TOP_PADDING)
                        .items_center()
                        .gap(RAIL_SERVER_GAP)
                        .children(servers.into_iter().enumerate().map(|(idx, srv)| {
                            let is_active = srv.id == active_id;
                            let badge_color = match srv.connection {
                                ServerConnectionState::FingerprintMismatch { .. }
                                | ServerConnectionState::ProtocolMismatch { .. }
                                | ServerConnectionState::Offline { .. }
                                | ServerConnectionState::Revoked(_) => Some(cx.theme().danger),
                                ServerConnectionState::Syncing
                                | ServerConnectionState::Reconnecting
                                | ServerConnectionState::ActivationRequired => {
                                    Some(cx.theme().warning)
                                }
                                ServerConnectionState::Ready if !srv.card.tls => {
                                    Some(cx.theme().warning)
                                }
                                _ => None,
                            };
                            let srv_id = srv.id.clone();
                            let srv_id_right = srv.id.clone();
                            let tooltip_name = srv.display_name.clone();
                            let icon_image = state.media_source(&srv.id, srv.icon.as_deref());
                            let display_name_tile = srv.display_name.clone();

                            div()
                                .id(("server-rail-item", idx))
                                .relative()
                                .w_full()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tooltip_name.clone()).build(window, cx)
                                })
                                .on_click({
                                    let store = store.clone();
                                    move |_, _, cx| {
                                        let srv_id = srv_id.clone();
                                        with_store(&store, cx, |s, cx| s.select_server(srv_id, cx));
                                    }
                                })
                                .on_mouse_down(MouseButton::Right, {
                                    let store = store.clone();
                                    move |event, _, cx| {
                                        cx.stop_propagation();
                                        let srv_id = srv_id_right.clone();
                                        with_store(&store, cx, |s, cx| {
                                            s.open_server_menu(
                                                ServerContextMenu {
                                                    server_id: srv_id,
                                                    position: event.position,
                                                },
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .child({
                                    hover_surface(("server-rail-tile", idx), move |t, cx| {
                                        let bg = if is_active {
                                            cx.theme().primary
                                        } else {
                                            lerp_oklab(
                                                cx.theme().secondary,
                                                secondary_surface_hover(cx),
                                                t,
                                            )
                                        };
                                        let fg = if is_active {
                                            cx.theme().primary_foreground
                                        } else {
                                            lerp_oklab(
                                                cx.theme().secondary_foreground,
                                                cx.theme().foreground,
                                                t,
                                            )
                                        };
                                        let ring_color = if is_active {
                                            cx.theme().primary
                                        } else {
                                            lerp_oklab(cx.theme().transparent, cx.theme().border, t)
                                        };
                                        // Symmetric concentric outer ring (`40px` tile + `2px` gap
                                        // + `2px` stroke = `48px` box, `8 + 2 + 2 = 12px` radius)
                                        // so the active indicator stays centered inside the `64px`
                                        // rail with symmetric `~8px` insets.
                                        div()
                                            .id(("server-rail-tile", idx))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .p(ui_rem(2.))
                                            .rounded(ui_rem(12.))
                                            .border_2()
                                            .border_color(ring_color)
                                            .child(
                                                div()
                                                    .relative()
                                                    .size(RAIL_SERVER_TILE_SIZE)
                                                    .rounded_lg()
                                                    .child(server_icon_view(
                                                        &display_name_tile,
                                                        icon_image.clone(),
                                                        RAIL_SERVER_TILE_SIZE
                                                            .to_pixels(cx.theme().font_size),
                                                        bg,
                                                        fg,
                                                    ))
                                                    .when_some(badge_color, |this, color| {
                                                        this.child(
                                                            div()
                                                                .absolute()
                                                                .top(ui_rem(-2.))
                                                                .right(ui_rem(-2.))
                                                                .size(ui_rem(10.))
                                                                .rounded_full()
                                                                .bg(color)
                                                                .border_2()
                                                                .border_color(cx.theme().title_bar),
                                                        )
                                                    }),
                                            )
                                    })
                                    .enabled(!is_active)
                                })
                        }))
                        .child({
                            let store = store.clone();
                            // Mirrors the server tile's transparent concentric ring footprint
                            // (`p(2px) + border_2()`) so the `+` tile shares identical horizontal
                            // centering and vertical rhythm with server tiles at every UI scale.
                            // Pass `Icon` as a direct child with `.p_0()` instead of `Button::icon`
                            // so `Button::render` does not override the glyph size back to 16px.
                            div()
                                .w_full()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .p(ui_rem(2.))
                                        .border_2()
                                        .border_color(cx.theme().transparent)
                                        .child(hover_button(
                                            "rail-add-server",
                                            HoverButtonKind::Outline,
                                            move |btn| {
                                                btn.size(RAIL_SERVER_TILE_SIZE)
                                                    .p_0()
                                                    .rounded_lg()
                                                    .tooltip(t!("app.rail.add_server"))
                                                    .on_click(move |_, _, cx| {
                                                        with_store(&store, cx, |s, cx| {
                                                            s.set_overlay(
                                                                ActiveOverlay::AddServer,
                                                                cx,
                                                            );
                                                        });
                                                    })
                                                    .child(
                                                        Icon::new(IconName::Plus)
                                                            .size(RAIL_ADD_ICON_SIZE),
                                                    )
                                            },
                                        )),
                                )
                        }),
                ),
        )
        .child(
            v_flex()
                .w_full()
                .flex_shrink_0()
                .items_center()
                .py(RAIL_BOTTOM_PADDING)
                .gap(RAIL_TOOL_GAP)
                .border_t_1()
                .border_color(cx.theme().border)
                .map(|this| {
                    #[cfg(feature = "mock-runtime")]
                    {
                        this.when(has_debug, |this| {
                            let store = store.clone();
                            this.child(hover_button(
                                "rail-debug-panel",
                                if debug_open {
                                    HoverButtonKind::Primary
                                } else {
                                    HoverButtonKind::RailTool
                                },
                                move |btn| {
                                    btn.size(RAIL_TOOL_SIZE)
                                        .p_0()
                                        .rounded_lg()
                                        .tooltip(t!("app.rail.debug_panel"))
                                        .on_click(move |_, _, cx| {
                                            with_store(&store, cx, |s, cx| {
                                                s.toggle_debug_panel(cx)
                                            });
                                        })
                                        .child(Icon::new(IconName::Bug).size(RAIL_TOOL_ICON_SIZE))
                                },
                            ))
                        })
                    }
                    #[cfg(not(feature = "mock-runtime"))]
                    {
                        this
                    }
                })
                .child({
                    let store = store.clone();
                    hover_button("rail-theme-toggle", HoverButtonKind::RailTool, move |btn| {
                        btn.size(RAIL_TOOL_SIZE)
                            .p_0()
                            .rounded_lg()
                            .tooltip(t!("app.title_bar.toggle_theme"))
                            .on_click(move |_, _, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_theme_mode(next_theme, cx);
                                });
                            })
                            .child(Icon::new(theme_icon).size(RAIL_TOOL_ICON_SIZE))
                    })
                })
                .child(render_zephyrpass_rail_slot(store, window, cx))
                .child({
                    let store = store.clone();
                    let target_tab = if has_ready_update {
                        AppSettingsTab::About
                    } else {
                        AppSettingsTab::default()
                    };
                    div()
                        .relative()
                        .size(RAIL_TOOL_SIZE)
                        .child(hover_button(
                            "rail-app-settings",
                            HoverButtonKind::RailTool,
                            move |btn| {
                                btn.size(RAIL_TOOL_SIZE)
                                    .p_0()
                                    .rounded_lg()
                                    .tooltip(t!("app.rail.app_settings"))
                                    .on_click(move |_, _, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.set_overlay(
                                                ActiveOverlay::AppSettings(target_tab),
                                                cx,
                                            );
                                        });
                                    })
                                    .child(Icon::new(IconName::Settings).size(RAIL_TOOL_ICON_SIZE))
                            },
                        ))
                        .when(has_ready_update, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .top(ui_rem(6.))
                                    .right(ui_rem(6.))
                                    .size(ui_rem(9.))
                                    .rounded_full()
                                    .bg(cx.theme().primary)
                                    .border_2()
                                    .border_color(cx.theme().title_bar),
                            )
                        })
                }),
        )
}

/// Renders the cursor-anchored right-click context menu for a community server tile in the
/// far-left rail (`Copy ServerCard`, `Edit Server Connection…`, `Sign Out`, and `Remove Server`).
pub fn render_server_context_menu(
    store: &Entity<AppStore>,
    menu: &ServerContextMenu,
    cx: &App,
) -> impl IntoElement + use<> {
    let Some(profile) = store
        .read(cx)
        .servers()
        .iter()
        .find(|s| s.id == menu.server_id)
        .cloned()
    else {
        return div().into_any_element();
    };

    let server_id = profile.id.clone();
    let display_name = profile.display_name.clone();
    let menu_icon_image = store
        .read(cx)
        .media_source(&profile.id, profile.icon.as_deref());
    let endpoint = format!(
        "{}:{}{}",
        profile.card.host, profile.card.port, profile.card.base_path
    );
    let card_url = profile.card.without_invite().to_canonical_url();
    let is_authenticated = matches!(
        profile.connection,
        ServerConnectionState::Ready
            | ServerConnectionState::Syncing
            | ServerConnectionState::Reconnecting
    );
    let logging_out = store.read(cx).is_pending(&PendingOp::Logout);
    let removing = store
        .read(cx)
        .is_pending(&PendingOp::RemoveServer(server_id.clone()));
    let updating = store
        .read(cx)
        .is_pending(&PendingOp::UpdateServer(server_id.clone()));
    let busy = logging_out || removing || updating;

    let store_out = store.clone();
    let store_copy = store.clone();
    let store_edit = store.clone();
    let store_logout = store.clone();
    let store_remove = store.clone();
    let profile_for_edit = profile.clone();
    let server_id_logout = server_id.clone();
    let server_id_remove = server_id.clone();
    let display_name_remove = display_name.clone();

    deferred(
        anchored()
            .position(menu.position)
            .anchor(Anchor::TopLeft)
            .snap_to_window_with_margin(px(8.))
            .child(
                v_flex()
                    .id("server-rail-context-menu")
                    .w(POPOVER_WIDTH)
                    .popover_style(cx)
                    .p_2()
                    .gap_2()
                    .occlude()
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down_out(move |event, _, cx| {
                        // Guard against same-event dismissal when right-clicking another server
                        // tile already opened a replacement menu at `event.position`.
                        if event.button == MouseButton::Right
                            && store_out
                                .read(cx)
                                .server_menu()
                                .is_some_and(|active| active.position == event.position)
                        {
                            return;
                        }
                        with_store(&store_out, cx, |s, cx| s.close_server_menu(cx));
                    })
                    .child(
                        h_flex()
                            .px_2p5()
                            .py_1()
                            .items_center()
                            .gap_2p5()
                            .child(server_icon_view(
                                &display_name,
                                menu_icon_image,
                                ui_px(32., cx),
                                cx.theme().secondary,
                                cx.theme().secondary_foreground,
                            ))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_1p5()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .line_height(ui_rem(20.))
                                                    .truncate()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .child(display_name),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .child(server_transport_badge(&profile.card)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .line_height(ui_rem(16.))
                                            .truncate()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(endpoint),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_0p5()
                            .pt_2()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(hover_context_menu_button(
                                "srv-ctx-copy-card",
                                HoverButtonKind::Ghost,
                                IconName::Copy,
                                t!("app.server_menu.copy_card"),
                                false,
                                move |btn| {
                                    btn.on_click(move |_, window, cx| {
                                        with_store(&store_copy, cx, |s, cx| {
                                            s.close_server_menu(cx)
                                        });
                                        AppStore::copy_text(card_url.clone(), window, cx);
                                    })
                                },
                            ))
                            .child(
                                hover_context_menu_button(
                                    "srv-ctx-edit-card",
                                    HoverButtonKind::Ghost,
                                    IconName::Pencil,
                                    t!("app.server_menu.edit_connection"),
                                    false,
                                    move |btn| {
                                        btn.on_click(move |_, window, cx| {
                                            with_store(&store_edit, cx, |s, cx| {
                                                s.close_server_menu(cx)
                                            });
                                            open_edit_server_dialog(
                                                store_edit.clone(),
                                                profile_for_edit.clone(),
                                                window,
                                                cx,
                                            );
                                        })
                                    },
                                )
                                .disabled(busy),
                            )
                            .when(is_authenticated, |list| {
                                list.child(
                                    hover_context_menu_button(
                                        "srv-ctx-logout",
                                        HoverButtonKind::Ghost,
                                        IconName::LogOut,
                                        t!("app.server_menu.logout"),
                                        logging_out,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                let sid = server_id_logout.clone();
                                                with_store(&store_logout, cx, |s, cx| {
                                                    s.close_server_menu(cx);
                                                    s.logout_server(sid, window, cx);
                                                });
                                            })
                                        },
                                    )
                                    .disabled(busy && !logging_out),
                                )
                            }),
                    )
                    .child(
                        v_flex()
                            .gap_0p5()
                            .pt_2()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(
                                hover_context_menu_button(
                                    "srv-ctx-remove",
                                    HoverButtonKind::Ghost,
                                    IconName::Trash,
                                    t!("app.server_menu.remove_server"),
                                    false,
                                    move |btn| {
                                        btn.on_click(move |_, window, cx| {
                                            with_store(&store_remove, cx, |s, cx| {
                                                s.close_server_menu(cx)
                                            });
                                            let sid = server_id_remove.clone();
                                            let store_confirm = store_remove.clone();
                                            open_confirm_dialog(
                                                store_remove.clone(),
                                                PendingOp::RemoveServer(sid.clone()),
                                                "confirm-remove-server",
                                                t!("app.confirm.remove_server_title"),
                                                Some(display_name_remove.clone().into()),
                                                t!("app.confirm.remove_server_desc"),
                                                t!("app.server_menu.remove_server"),
                                                move |window, cx| {
                                                    let sid = sid.clone();
                                                    with_store(&store_confirm, cx, |s, cx| {
                                                        s.remove_server(sid, true, window, cx);
                                                    });
                                                },
                                                window,
                                                cx,
                                            );
                                        })
                                    },
                                )
                                .disabled(busy),
                            ),
                    ),
            ),
    )
    .with_priority(1)
    .into_any_element()
}

// Orders signed-in desktop ZephyrPass sessions with the official default issuer first.
fn ordered_zephyrpass_sessions(
    sessions: &[ZephyrPassSessionSummary],
) -> Vec<ZephyrPassSessionSummary> {
    let default_key = DEFAULT_ZEPHYRPASS_ISSUER.trim_end_matches('/');
    let mut ordered = sessions.to_vec();
    ordered.sort_by_key(|sess| {
        let is_default = sess.issuer.trim().trim_end_matches('/') == default_key;
        (!is_default, sess.issuer.clone())
    });
    ordered
}

// Extracts a compact host/path label from a ZephyrPass issuer URL for secondary popover subtitles.
fn display_issuer_host(issuer: &str) -> String {
    let trimmed = issuer.trim().trim_end_matches('/');
    trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
        .to_owned()
}

// Renders the bottom-left global ZephyrPass account entry and its right-opening popover menu.
fn render_zephyrpass_rail_slot(
    store: &Entity<AppStore>,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let state = store.read(cx);
    let sessions = ordered_zephyrpass_sessions(state.zephyrpass_sessions());
    let primary_session = sessions.first().cloned();
    let menu_open = state.zephyrpass_menu_open();
    let pending_login = state.pending_zephyrpass_login_issuer().is_some();

    let (avatar_image, badge_color, tooltip_text) = if let Some(ref sess) = primary_session {
        let image = state.zephyrpass_avatar_source(sess.profile.avatar_url.as_deref());
        let badge = if pending_login || !sess.has_services_scope {
            Some(cx.theme().warning)
        } else {
            Some(cx.theme().success)
        };
        let tip = format!("{} (@{})", sess.profile.nickname, sess.profile.username);
        (image, badge, tip)
    } else {
        let badge = pending_login.then_some(cx.theme().primary);
        let tip = t!("app.rail.zephyrpass_account").to_string();
        (None, badge, tip)
    };

    let trigger_kind = if menu_open {
        HoverButtonKind::Secondary
    } else {
        HoverButtonKind::RailTool
    };
    let store_hover = store.clone();
    let store_click = store.clone();
    let store_out = store.clone();
    let trigger_avatar = primary_session.as_ref().map(|sess| {
        user_avatar(
            &sess.profile.nickname,
            avatar_image,
            Size::Size(ui_px(RAIL_AVATAR_SIZE_PX, cx)),
            cx,
        )
        .into_any_element()
    });

    div()
        .id("rail-zephyrpass-slot")
        .relative()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id("rail-zephyrpass-trigger-wrap")
                .relative()
                .size(RAIL_TOOL_SIZE)
                .on_hover(move |hovered, _, cx| {
                    with_store(&store_hover, cx, |s, _| {
                        s.set_zephyrpass_trigger_hovered(*hovered);
                    });
                })
                .child(hover_button(
                    "rail-zephyrpass-account",
                    trigger_kind,
                    move |btn| {
                        let btn = btn
                            .size(RAIL_TOOL_SIZE)
                            .p_0()
                            .rounded_lg()
                            .when(!menu_open, |b| b.tooltip(tooltip_text))
                            .on_click(move |_, _, cx| {
                                with_store(&store_click, cx, |s, cx| {
                                    s.toggle_zephyrpass_menu(cx);
                                });
                            });
                        if let Some(avatar) = trigger_avatar {
                            btn.child(avatar)
                        } else {
                            btn.child(Icon::new(IconName::CircleUser).size(RAIL_TOOL_ICON_SIZE))
                        }
                    },
                ))
                .when_some(badge_color, |this, color| {
                    let is_signed_in = primary_session.is_some();
                    this.child(
                        div()
                            .absolute()
                            .map(|d| {
                                if is_signed_in {
                                    d.bottom(ui_rem(4.)).right(ui_rem(4.)).size(ui_rem(10.))
                                } else {
                                    d.top(ui_rem(6.)).right(ui_rem(6.)).size(ui_rem(9.))
                                }
                            })
                            .rounded_full()
                            .bg(color)
                            .border_2()
                            .border_color(cx.theme().title_bar),
                    )
                }),
        )
        .when(menu_open, |slot| {
            slot.child(
                div().absolute().bottom_0().right_0().child(
                    deferred(
                        anchored()
                            .anchor(Anchor::BottomLeft)
                            .snap_to_window_with_margin(px(8.))
                            .child(
                                div()
                                    .id("rail-zephyrpass-popover-wrap")
                                    .pl_2()
                                    .occlude()
                                    .on_mouse_down_out(move |_, _, cx| {
                                        if store_out.read(cx).is_zephyrpass_trigger_hovered() {
                                            return;
                                        }
                                        with_store(&store_out, cx, |s, cx| {
                                            s.close_zephyrpass_menu(cx);
                                        });
                                    })
                                    .child(render_zephyrpass_account_popover(store, window, cx)),
                            ),
                    )
                    .with_priority(1),
                ),
            )
        })
}

// Renders the right-anchored global ZephyrPass account popover (waiting, signed-out, or sessions).
fn render_zephyrpass_account_popover(
    store: &Entity<AppStore>,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let state = store.read(cx);
    let sessions = ordered_zephyrpass_sessions(state.zephyrpass_sessions());
    let pending_login_issuer = state.pending_zephyrpass_login_issuer().map(str::to_owned);
    let default_key = DEFAULT_ZEPHYRPASS_ISSUER.trim_end_matches('/');
    let has_default_session = sessions
        .iter()
        .any(|s| s.issuer.trim().trim_end_matches('/') == default_key);

    if let Some(issuer) = pending_login_issuer {
        let store_cancel = store.clone();
        return v_flex()
            .id("rail-zephyrpass-popover")
            .w(ZEPHYRPASS_POPOVER_WIDTH)
            .popover_style(cx)
            .p_2()
            .gap_2()
            .child(
                div().px_2p5().pt_1().child(
                    IconLabel::new(IconName::CircleUser, t!("app.onboarding.zephyrpass_brand"))
                        .small()
                        .font_semibold()
                        .no_truncate(),
                ),
            )
            .child(
                h_flex()
                    .px_2p5()
                    .pb_1()
                    .items_center()
                    .gap_2()
                    .child(Spinner::new().small().color(cx.theme().primary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .line_height(ui_rem(16.))
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("app.onboarding.zephyrpass_waiting_browser")),
                    ),
            )
            .child(
                v_flex()
                    .gap_0p5()
                    .pt_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(hover_context_menu_button(
                        "rail-zp-cancel-login",
                        HoverButtonKind::Ghost,
                        IconName::X,
                        t!("app.common.cancel"),
                        false,
                        move |btn| {
                            btn.on_click(move |_, _, cx| {
                                let iss = issuer.clone();
                                with_store(&store_cancel, cx, |s, cx| {
                                    s.cancel_zephyrpass_login(&iss, cx);
                                });
                            })
                        },
                    )),
            )
            .into_any_element();
    }

    if sessions.is_empty() {
        let store_login = store.clone();
        let store_settings = store.clone();
        return v_flex()
            .id("rail-zephyrpass-popover")
            .w(ZEPHYRPASS_POPOVER_WIDTH)
            .popover_style(cx)
            .p_2()
            .gap_2()
            .child(
                h_flex()
                    .px_2p5()
                    .py_1()
                    .items_center()
                    .gap_2p5()
                    .child(
                        div()
                            .size(ui_rem(32.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(cx.theme().secondary)
                            .border_1()
                            .border_color(cx.theme().border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::CircleUser)
                                    .size(ui_rem(16.))
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .line_height(ui_rem(20.))
                                    .truncate()
                                    .text_sm()
                                    .font_semibold()
                                    .child(t!("app.onboarding.zephyrpass_brand")),
                            )
                            .child(
                                div()
                                    .line_height(ui_rem(16.))
                                    .truncate()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("app.rail.zephyrpass_not_signed_in")),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .gap_0p5()
                    .pt_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(hover_context_menu_button(
                        "rail-zp-sign-in",
                        HoverButtonKind::Ghost,
                        IconName::KeyRound,
                        t!("app.onboarding.sign_in_with_zephyrpass"),
                        false,
                        move |btn| {
                            btn.on_click(move |_, window, cx| {
                                with_store(&store_login, cx, |s, cx| {
                                    s.start_zephyrpass_login(
                                        DEFAULT_ZEPHYRPASS_ISSUER.to_owned(),
                                        window,
                                        cx,
                                    );
                                });
                            })
                        },
                    ))
                    .child(hover_context_menu_button(
                        "rail-zp-open-settings-signed-out",
                        HoverButtonKind::Ghost,
                        IconName::Settings,
                        t!("app.rail.zephyrpass_settings"),
                        false,
                        move |btn| {
                            btn.on_click(move |_, _, cx| {
                                with_store(&store_settings, cx, |s, cx| {
                                    s.close_zephyrpass_menu(cx);
                                    s.set_overlay(
                                        ActiveOverlay::AppSettings(AppSettingsTab::ZephyrPass),
                                        cx,
                                    );
                                });
                            })
                        },
                    )),
            )
            .into_any_element();
    }

    let multi_session = sessions.len() > 1;
    let cloud_sync_enabled = state.cloud_sync().enabled;
    let sync_status = state.cloud_sync_status().clone();
    let syncing_now =
        state.is_pending(&PendingOp::CloudSyncNow) || sync_status.phase == CloudSyncPhase::Syncing;
    let store_default_login = store.clone();
    let max_popover_h = (window.viewport_size().height - px(24.)).max(px(200.));
    v_flex()
        .id("rail-zephyrpass-popover")
        .w(ZEPHYRPASS_POPOVER_WIDTH)
        .max_h(max_popover_h)
        .overflow_y_scrollbar()
        .popover_style(cx)
        .p_2()
        .gap_2()
        .children(sessions.into_iter().enumerate().map(|(idx, sess)| {
            let issuer = sess.issuer.clone();
            let issuer_key = issuer.trim().trim_end_matches('/').to_owned();
            let show_issuer = multi_session || issuer_key != default_key;
            let logging_out = state.is_pending(&PendingOp::ZephyrPassLogout(issuer_key));
            let avatar_image = state.zephyrpass_avatar_source(sess.profile.avatar_url.as_deref());
            let missing_scope = !sess.has_services_scope;
            let is_primary = idx == 0;
            let needs_sync_scope = is_primary
                && cloud_sync_enabled
                && (!sess.has_sync_scope || sync_status.phase == CloudSyncPhase::ScopeRequired);
            let show_sync_now = is_primary && cloud_sync_enabled && !needs_sync_scope;

            let store_reauth = store.clone();
            let store_sync = store.clone();
            let store_auth_sync = store.clone();
            let store_settings = store.clone();
            let store_manage = store.clone();
            let store_logout = store.clone();
            let issuer_reauth = issuer.clone();
            let issuer_manage = issuer.clone();
            let issuer_logout = issuer;

            v_flex()
                .gap_2()
                .when(idx > 0, |col| {
                    col.pt_2().border_t_1().border_color(cx.theme().border)
                })
                .child(
                    h_flex()
                        .px_2p5()
                        .py_1()
                        .items_center()
                        .gap_2p5()
                        .child(user_avatar(
                            &sess.profile.nickname,
                            avatar_image,
                            Size::Size(ui_px(32., cx)),
                            cx,
                        ))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .line_height(ui_rem(20.))
                                        .truncate()
                                        .text_sm()
                                        .font_semibold()
                                        .child(sess.profile.nickname),
                                )
                                .child(
                                    div()
                                        .line_height(ui_rem(16.))
                                        .truncate()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("@{}", sess.profile.username)),
                                )
                                .when(show_issuer, |col| {
                                    col.child(
                                        div()
                                            .line_height(ui_rem(16.))
                                            .truncate()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(display_issuer_host(&issuer_manage)),
                                    )
                                }),
                        ),
                )
                .when(missing_scope, |col| {
                    col.child(div().px_2p5().child(inline_notice(
                        IconName::TriangleAlert,
                        cx.theme().warning,
                        t!("app.error.zephyrpass_insufficient_scope"),
                    )))
                })
                .child(
                    v_flex()
                        .gap_0p5()
                        .pt_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .when(missing_scope, |list| {
                            list.child(hover_context_menu_button(
                                ("rail-zp-reauth", idx),
                                HoverButtonKind::Ghost,
                                IconName::KeyRound,
                                t!("app.onboarding.zephyrpass_reauthorize"),
                                false,
                                move |btn| {
                                    btn.on_click(move |_, window, cx| {
                                        let iss = issuer_reauth.clone();
                                        with_store(&store_reauth, cx, |s, cx| {
                                            s.start_zephyrpass_login(iss, window, cx);
                                        });
                                    })
                                },
                            ))
                        })
                        .when(needs_sync_scope, |list| {
                            list.child(hover_context_menu_button(
                                ("rail-zp-auth-sync", idx),
                                HoverButtonKind::Ghost,
                                IconName::KeyRound,
                                t!("app.personal_settings.zp_authorize_sync"),
                                false,
                                move |btn| {
                                    btn.on_click(move |_, window, cx| {
                                        with_store(&store_auth_sync, cx, |s, cx| {
                                            s.authorize_zephyrpass_sync(true, window, cx);
                                        });
                                    })
                                },
                            ))
                        })
                        .when(show_sync_now, |list| {
                            list.child(hover_context_menu_button(
                                ("rail-zp-sync-now", idx),
                                HoverButtonKind::Ghost,
                                IconName::RefreshCw,
                                t!("app.personal_settings.zp_sync_now"),
                                syncing_now,
                                move |btn| {
                                    btn.on_click(move |_, window, cx| {
                                        with_store(&store_sync, cx, |s, cx| {
                                            s.sync_cloud_now(true, window, cx);
                                        });
                                    })
                                },
                            ))
                        })
                        .when(is_primary, |list| {
                            list.child(hover_context_menu_button(
                                "rail-zp-open-settings",
                                HoverButtonKind::Ghost,
                                IconName::Settings,
                                t!("app.rail.zephyrpass_settings"),
                                false,
                                move |btn| {
                                    btn.on_click(move |_, _, cx| {
                                        with_store(&store_settings, cx, |s, cx| {
                                            s.close_zephyrpass_menu(cx);
                                            s.set_overlay(
                                                ActiveOverlay::AppSettings(
                                                    AppSettingsTab::ZephyrPass,
                                                ),
                                                cx,
                                            );
                                        });
                                    })
                                },
                            ))
                        })
                        .child(hover_context_menu_button(
                            ("rail-zp-manage", idx),
                            HoverButtonKind::Ghost,
                            IconName::Globe,
                            t!("app.account_settings.manage_on_zephyrpass"),
                            false,
                            move |btn| {
                                btn.on_click(move |_, window, cx| {
                                    let target = issuer_manage.clone();
                                    with_store(&store_manage, cx, |s, cx| {
                                        s.close_zephyrpass_menu(cx);
                                        s.open_external_url(&target, window, cx);
                                    });
                                })
                            },
                        ))
                        .child(hover_context_menu_button(
                            ("rail-zp-signout", idx),
                            HoverButtonKind::Ghost,
                            IconName::LogOut,
                            t!("app.account_settings.sign_out_zephyrpass"),
                            logging_out,
                            move |btn| {
                                btn.on_click(move |_, window, cx| {
                                    let iss = issuer_logout.clone();
                                    with_store(&store_logout, cx, |s, cx| {
                                        s.logout_zephyrpass(iss, window, cx);
                                    });
                                })
                            },
                        )),
                )
        }))
        .when(!has_default_session, |col| {
            col.child(
                v_flex()
                    .gap_0p5()
                    .pt_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(hover_context_menu_button(
                        "rail-zp-sign-in-default",
                        HoverButtonKind::Ghost,
                        IconName::KeyRound,
                        t!("app.onboarding.sign_in_with_zephyrpass"),
                        false,
                        move |btn| {
                            btn.on_click(move |_, window, cx| {
                                with_store(&store_default_login, cx, |s, cx| {
                                    s.start_zephyrpass_login(
                                        DEFAULT_ZEPHYRPASS_ISSUER.to_owned(),
                                        window,
                                        cx,
                                    );
                                });
                            })
                        },
                    )),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_core::model::ZephyrPassProfile;

    fn mock_session(issuer: &str) -> ZephyrPassSessionSummary {
        ZephyrPassSessionSummary {
            issuer: issuer.to_owned(),
            profile: ZephyrPassProfile {
                user_id: "usr_1".to_owned(),
                username: "alice".to_owned(),
                nickname: "Alice".to_owned(),
                avatar_url: None,
                email: None,
            },
            scopes: vec!["profile".to_owned(), "services".to_owned()],
            has_services_scope: true,
            has_sync_scope: false,
        }
    }

    #[test]
    fn ordered_zephyrpass_sessions_prioritizes_official_default_issuer() {
        let ordered = ordered_zephyrpass_sessions(&[
            mock_session("https://auth.example.com"),
            mock_session("https://pass.zephyrvox.top/"),
            mock_session("https://accounts.beta.test"),
        ]);
        let issuers: Vec<&str> = ordered.iter().map(|s| s.issuer.as_str()).collect();
        assert_eq!(
            issuers,
            vec![
                "https://pass.zephyrvox.top/",
                "https://accounts.beta.test",
                "https://auth.example.com",
            ]
        );
    }

    #[test]
    fn display_issuer_host_strips_scheme_and_trailing_slashes() {
        assert_eq!(
            display_issuer_host("https://pass.zephyrvox.top/"),
            "pass.zephyrvox.top"
        );
        assert_eq!(
            display_issuer_host("http://127.0.0.1:8080/auth/"),
            "127.0.0.1:8080/auth"
        );
    }
}
