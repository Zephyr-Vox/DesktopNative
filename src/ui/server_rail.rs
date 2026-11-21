//! Far-left 56px server switcher rail for client-local multi-community navigation.

use crate::app::{ActiveOverlay, AppSettingsTab, AppStore, with_store};
use crate::model::ServerConnectionState;
use crate::ui::common::server_monogram;
use crate::ui::tokens::SERVER_RAIL_WIDTH;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, StyledExt as _, ThemeMode,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Uniform square tile dimension (`38x38px`) shared by server switcher items and bottom rail tools.
const RAIL_TILE_SIZE: gpui_kit::Pixels = px(38.);

/// Renders the fixed 56px server switcher rail on the far left of the window.
pub fn render_server_rail(store: &Entity<AppStore>, cx: &App) -> impl IntoElement {
    let state = store.read(cx);
    let servers = state.servers().to_vec();
    let active_id = state.active_server_id().to_string();
    let debug_open = state.debug_panel_open();
    let has_debug = state.has_debug_controls();
    let theme_mode = state.theme_mode();

    let next_theme = match theme_mode {
        ThemeMode::Dark => ThemeMode::Light,
        ThemeMode::Light => ThemeMode::Dark,
    };
    let theme_icon = match theme_mode {
        ThemeMode::Dark => IconName::Sun,
        ThemeMode::Light => IconName::Moon,
    };

    // High-contrast full-tile hover style matching the 38x38 server tiles above.
    let rail_tool_variant = ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .foreground(cx.theme().muted_foreground)
        .hover(cx.theme().accent)
        .hover_foreground(cx.theme().accent_foreground)
        .active(cx.theme().secondary);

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
                        | ServerConnectionState::Revoked(_) => Some(cx.theme().danger),
                        ServerConnectionState::Syncing
                        | ServerConnectionState::Reconnecting
                        | ServerConnectionState::ActivationRequired => Some(cx.theme().warning),
                        ServerConnectionState::Ready if !srv.card.tls => Some(cx.theme().warning),
                        _ => None,
                    };
                    let srv_id = srv.id.clone();

                    div()
                        .id(("server-rail-item", idx))
                        .relative()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click({
                            let store = store.clone();
                            move |_, _, cx| {
                                let srv_id = srv_id.clone();
                                with_store(&store, cx, |s, cx| s.select_server(srv_id, cx));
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
                        .child(
                            div()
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
                                    cx.theme().secondary
                                })
                                .text_color(if is_active {
                                    cx.theme().primary_foreground
                                } else {
                                    cx.theme().secondary_foreground
                                })
                                .when(!is_active, |this| {
                                    this.hover(|s| {
                                        s.bg(cx.theme().accent)
                                            .text_color(cx.theme().accent_foreground)
                                    })
                                })
                                .child(server_monogram(&srv.display_name))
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
                                }),
                        )
                }))
                .child(
                    Button::new("rail-add-server")
                        .outline()
                        .size(RAIL_TILE_SIZE)
                        .rounded_lg()
                        .icon(Icon::new(IconName::Plus).size(px(18.)))
                        .tooltip(t!("app.rail.add_server"))
                        .on_click({
                            let store = store.clone();
                            move |_, _, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_overlay(ActiveOverlay::AddServer, cx);
                                });
                            }
                        }),
                ),
        )
        .child(
            v_flex()
                .w_full()
                .items_center()
                .gap_0()
                .pt_1()
                .border_t_1()
                .border_color(cx.theme().border)
                .when(has_debug, |this| {
                    this.child(
                        Button::new("rail-debug-panel")
                            .map(|btn| {
                                if debug_open {
                                    btn.primary()
                                } else {
                                    btn.custom(rail_tool_variant)
                                }
                            })
                            .size(RAIL_TILE_SIZE)
                            .rounded_lg()
                            .icon(Icon::new(IconName::Bug).size(px(18.)))
                            .tooltip(t!("app.rail.debug_panel"))
                            .on_click({
                                let store = store.clone();
                                move |_, _, cx| {
                                    with_store(&store, cx, |s, cx| s.toggle_debug_panel(cx));
                                }
                            }),
                    )
                })
                .child(
                    Button::new("rail-theme-toggle")
                        .custom(rail_tool_variant)
                        .size(RAIL_TILE_SIZE)
                        .rounded_lg()
                        .icon(Icon::new(theme_icon).size(px(18.)))
                        .tooltip(t!("app.title_bar.toggle_theme"))
                        .on_click({
                            let store = store.clone();
                            move |_, _, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_theme_mode(next_theme, cx);
                                });
                            }
                        }),
                )
                .child(
                    Button::new("rail-app-settings")
                        .custom(rail_tool_variant)
                        .size(RAIL_TILE_SIZE)
                        .rounded_lg()
                        .icon(Icon::new(IconName::Settings).size(px(18.)))
                        .tooltip(t!("app.rail.app_settings"))
                        .on_click({
                            let store = store.clone();
                            move |_, _, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_overlay(
                                        ActiveOverlay::AppSettings(AppSettingsTab::Audio),
                                        cx,
                                    );
                                });
                            }
                        }),
                ),
        )
}
