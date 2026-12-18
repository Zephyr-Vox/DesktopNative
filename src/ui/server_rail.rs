//! Far-left 56px server switcher rail for client-local multi-community navigation.

use crate::app::{
    ActiveOverlay, AppSettingsTab, AppStore, PendingOp, ServerContextMenu, with_store,
};
use crate::ui::components::{
    HoverButtonKind, hover_button, hover_context_menu_button, hover_surface, lerp_oklab,
    server_monogram, success_tag, warning_tag,
};
use crate::ui::dialogs::{open_confirm_dialog, open_edit_server_dialog};
use crate::ui::tokens::{POPOVER_WIDTH, SERVER_RAIL_WIDTH, secondary_surface_hover};
use client_core::model::ServerConnectionState;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, StyledExt as _, ThemeMode, ThemeStyled as _, h_flex,
    scroll::ScrollableElement as _, tooltip::Tooltip, v_flex,
};
use gpui_kit::{
    Anchor, App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, anchored, deferred, div,
    prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Uniform square tile dimension (`38x38px`) shared by server switcher items and bottom rail tools.
const RAIL_TILE_SIZE: gpui_kit::Pixels = px(38.);

/// Renders the fixed 56px server switcher rail on the far left of the window.
pub fn render_server_rail(store: &Entity<AppStore>, cx: &App) -> impl IntoElement {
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
        .py_2()
        .items_center()
        .justify_between()
        .child(
            v_flex()
                .flex_1()
                .w_full()
                .items_center()
                .gap_2()
                .overflow_y_scrollbar()
                .children(servers.into_iter().enumerate().map(|(idx, srv)| {
                    let is_active = srv.id == active_id;
                    let badge_color = match srv.connection {
                        ServerConnectionState::FingerprintMismatch { .. }
                        | ServerConnectionState::ProtocolMismatch { .. }
                        | ServerConnectionState::Offline { .. }
                        | ServerConnectionState::Revoked(_) => Some(cx.theme().danger),
                        ServerConnectionState::Syncing
                        | ServerConnectionState::Reconnecting
                        | ServerConnectionState::ActivationRequired => Some(cx.theme().warning),
                        ServerConnectionState::Ready if !srv.card.tls => Some(cx.theme().warning),
                        _ => None,
                    };
                    let srv_id = srv.id.clone();
                    let srv_id_right = srv.id.clone();
                    let tooltip_name = srv.display_name.clone();

                    div()
                        .id(("server-rail-item", idx))
                        .relative()
                        .w_full()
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
                        .when(is_active, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .w(px(3.))
                                    .h(px(24.))
                                    .rounded_r_full()
                                    .bg(cx.theme().primary),
                            )
                        })
                        .child({
                            let monogram = server_monogram(&srv.display_name);
                            hover_surface(("server-rail-tile", idx), move |t, cx| {
                                div()
                                    .id(("server-rail-tile", idx))
                                    .relative()
                                    .size(RAIL_TILE_SIZE)
                                    .rounded_lg()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_semibold()
                                    .bg(if is_active {
                                        cx.theme().primary
                                    } else {
                                        lerp_oklab(
                                            cx.theme().secondary,
                                            secondary_surface_hover(cx),
                                            t,
                                        )
                                    })
                                    .text_color(if is_active {
                                        cx.theme().primary_foreground
                                    } else {
                                        lerp_oklab(
                                            cx.theme().secondary_foreground,
                                            cx.theme().foreground,
                                            t,
                                        )
                                    })
                                    .child(monogram)
                                    .when_some(badge_color, |this, color| {
                                        this.child(
                                            div()
                                                .absolute()
                                                .top(px(-2.))
                                                .right(px(-2.))
                                                .size(px(10.))
                                                .rounded_full()
                                                .bg(color)
                                                .border_2()
                                                .border_color(cx.theme().title_bar),
                                        )
                                    })
                            })
                            .enabled(!is_active)
                        })
                }))
                .child({
                    let store = store.clone();
                    hover_button("rail-add-server", HoverButtonKind::Outline, move |btn| {
                        btn.size(RAIL_TILE_SIZE)
                            .rounded_lg()
                            .icon(Icon::new(IconName::Plus).size(px(18.)))
                            .tooltip(t!("app.rail.add_server"))
                            .on_click(move |_, _, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_overlay(ActiveOverlay::AddServer, cx);
                                });
                            })
                    })
                }),
        )
        .child(
            v_flex()
                .w_full()
                .items_center()
                .gap_0()
                .pt_1()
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
                                    btn.size(RAIL_TILE_SIZE)
                                        .rounded_lg()
                                        .icon(Icon::new(IconName::Bug).size(px(18.)))
                                        .tooltip(t!("app.rail.debug_panel"))
                                        .on_click(move |_, _, cx| {
                                            with_store(&store, cx, |s, cx| {
                                                s.toggle_debug_panel(cx)
                                            });
                                        })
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
                        btn.size(RAIL_TILE_SIZE)
                            .rounded_lg()
                            .icon(Icon::new(theme_icon).size(px(18.)))
                            .tooltip(t!("app.title_bar.toggle_theme"))
                            .on_click(move |_, _, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_theme_mode(next_theme, cx);
                                });
                            })
                    })
                })
                .child({
                    let store = store.clone();
                    let target_tab = if has_ready_update {
                        AppSettingsTab::About
                    } else {
                        AppSettingsTab::default()
                    };
                    div()
                        .relative()
                        .size(RAIL_TILE_SIZE)
                        .child(hover_button(
                            "rail-app-settings",
                            HoverButtonKind::RailTool,
                            move |btn| {
                                btn.size(RAIL_TILE_SIZE)
                                    .rounded_lg()
                                    .icon(Icon::new(IconName::Settings).size(px(18.)))
                                    .tooltip(t!("app.rail.app_settings"))
                                    .on_click(move |_, _, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.set_overlay(
                                                ActiveOverlay::AppSettings(target_tab),
                                                cx,
                                            );
                                        });
                                    })
                            },
                        ))
                        .when(has_ready_update, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .top(px(4.))
                                    .right(px(4.))
                                    .size(px(9.))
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
    let endpoint = format!("{}:{}", profile.card.host, profile.card.port);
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
                    .p_3()
                    .gap_2p5()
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
                            .items_center()
                            .gap_2p5()
                            .child(
                                div()
                                    .size(px(32.))
                                    .flex_shrink_0()
                                    .rounded_lg()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_semibold()
                                    .bg(cx.theme().secondary)
                                    .text_color(cx.theme().secondary_foreground)
                                    .child(server_monogram(&display_name)),
                            )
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
                                                    .line_height(px(20.))
                                                    .truncate()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .child(display_name),
                                            )
                                            .child(div().flex_shrink_0().child(
                                                if profile.card.tls {
                                                    success_tag(t!("app.server_menu.tls_pinned"))
                                                } else {
                                                    warning_tag(t!(
                                                        "app.server_menu.plaintext_badge"
                                                    ))
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .line_height(px(16.))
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
                            .pt_2p5()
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
                            .pt_2p5()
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
