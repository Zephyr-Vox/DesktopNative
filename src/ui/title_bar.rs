//! Custom cross-platform desktop window title bar built on `gpui-kit`'s native `TitleBar`.

use crate::app::{ActiveOverlay, AppStore, with_store};
use crate::ui::components::{HoverButtonKind, hover_button};
use crate::ui::dialogs::handle_window_close_request;
use crate::ui::tokens::{chrome_surface_bg, ui_px, ui_rem, workspace_divider_border};
use client_core::model::ServerConnectionState;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, TitleBar, h_flex, spinner::Spinner,
};
use gpui_kit::{
    App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Styled as _, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Renders the custom application title bar with brand identity, active workspace context,
/// active local voice jump pill, and platform window controls.
pub fn render_title_bar(store: &Entity<AppStore>, cx: &App) -> impl IntoElement {
    let state = store.read(cx);
    let overlay = state.active_overlay();
    let active_server = state.active_server();
    let server_name = active_server.map(|srv| srv.display_name.clone());

    // Resolve compact context breadcrumb for the current workspace or full-screen overlay.
    let context_label = match overlay {
        ActiveOverlay::AppSettings(_) => Some(t!("app.personal_settings.title").to_string()),
        ActiveOverlay::AccountSettings(_) => Some(match &server_name {
            Some(name) => format!("{name} / {}", t!("app.account_settings.title")),
            None => t!("app.account_settings.title").to_string(),
        }),
        ActiveOverlay::ServerSettings(_) => Some(match &server_name {
            Some(name) => format!("{name} / {}", t!("app.server_settings.title")),
            None => t!("app.server_settings.title").to_string(),
        }),
        ActiveOverlay::AddServer => Some(t!("app.onboarding.add_server_title").to_string()),
        ActiveOverlay::None => server_name,
    };

    // Show a compact voice jump pill whenever this client owns an active local voice session.
    let active_voice = state.snapshot().and_then(|snap| {
        let ch_id = snap.local_voice_channel_id()?;
        let ch = snap.channel_by_id(ch_id)?;
        Some((ch.id, ch.name.clone(), snap.voice_stage))
    });
    let voice_validating = state.is_voice_validating();
    // Show non-layout-shifting inline sync/reconnect status in the fixed-height title bar
    // only while a live workspace is active (initial cold-start sync uses the workspace skeleton).
    let live_sync_label = (!state.show_workspace_skeleton())
        .then(|| {
            active_server.and_then(|srv| match srv.connection {
                ServerConnectionState::Reconnecting => Some(t!("app.banner.reconnecting")),
                ServerConnectionState::Syncing => Some(t!("app.banner.syncing")),
                _ => None,
            })
        })
        .flatten();

    // Keep `TitleBar` at native `TITLE_BAR_HEIGHT` (`34px`) so `gpui-component`'s Windows/Linux
    // window control buttons, macOS traffic lights, and Dialog click-dismissal threshold stay
    // aligned across all UI scales (100%–200%), while gently capping inline chrome typography.
    let title_font = ui_px(12., cx).min(px(14.));
    let title_line_h = ui_px(16., cx).min(px(18.));
    let title_icon = ui_px(14., cx).min(px(16.));
    let title_dot = ui_px(6., cx).min(px(7.));

    let wallpaper_opacity = matches!(overlay, ActiveOverlay::None | ActiveOverlay::AddServer)
        .then(|| state.workspace_background_opacity())
        .flatten();

    TitleBar::new()
        .when_some(wallpaper_opacity, |bar, op| {
            bar.bg(chrome_surface_bg(Some(op), cx))
                .border_color(workspace_divider_border(Some(op), cx))
        })
        .on_close_window({
            let store = store.clone();
            move |_, window, cx| {
                handle_window_close_request(&store, window, cx);
            }
        })
        .child(
            // `TitleBar` is `34px` tall with a `1px` bottom border (`33px` inner track); `pt(1px)`
            // balances the bottom border and top window stroke while yielding an even `32px` track
            // so `24px` pills and `16px`/`18px` text line boxes center on whole pixels.
            h_flex()
                .flex_1()
                .h_full()
                .min_w_0()
                .pt(px(1.))
                .items_center()
                .gap_2()
                .mr_2()
                .overflow_hidden()
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1p5()
                        .child(
                            // Lucide `audio-lines` sits ~0.5 viewBox units high and MiSans Latin
                            // cap-height sits ~0.75px below the 16px line-box midpoint; a +1px
                            // optical nudge locks the waveform midline onto "ZephyrVox".
                            div()
                                .relative()
                                .top(px(1.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .child(
                                    Icon::new(IconName::AudioLines)
                                        .size(title_icon)
                                        .text_color(cx.theme().primary),
                                ),
                        )
                        .child(
                            div()
                                .line_height(title_line_h)
                                .text_size(title_font)
                                .font_semibold()
                                .text_color(cx.theme().foreground)
                                .child(t!("app.name")),
                        ),
                )
                .when_some(context_label, |row, label| {
                    row.child(
                        div()
                            .line_height(title_line_h)
                            .text_size(title_font)
                            .text_color(cx.theme().muted_foreground)
                            .flex_shrink_0()
                            .child("/"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .line_height(title_line_h)
                            .text_size(title_font)
                            .text_color(cx.theme().muted_foreground)
                            .truncate()
                            .child(label),
                    )
                })
                .when_some(live_sync_label, |row, sync_msg| {
                    row.child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1p5()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(cx.theme().secondary)
                            .child(Spinner::new().xsmall().color(cx.theme().warning))
                            .child(
                                div()
                                    .line_height(title_line_h)
                                    .text_size(title_font)
                                    .text_color(cx.theme().warning)
                                    .child(sync_msg),
                            ),
                    )
                })
                .when_some(
                    active_voice,
                    |row, (channel_id, channel_name, voice_stage)| {
                        let status_color = if voice_validating {
                            cx.theme().warning
                        } else if voice_stage
                            == client_core::model::VoiceConnectionStage::Disconnected
                        {
                            cx.theme().danger
                        } else {
                            cx.theme().success
                        };
                        // Isolate the interactive voice jump button from `TitleBar`'s `WindowControlArea::Drag`
                        // hitbox: `occlude()` prevents Windows `WM_NCHITTEST` from returning `HTCAPTION`
                        // over the pill (avoiding caption drag/double-click maximize), while stopping
                        // left-button propagation after the child `Button` records `pending_mouse_down`
                        // guarantees `WM_NCLBUTTONDOWN` can never enter Win32's modal move loop and swallow
                        // the release event even on a fast pointer transition from the drag area.
                        row.child(
                            div()
                                .flex_shrink_0()
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .child({
                                    let pill_content = h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .max_w(ui_rem(180.))
                                        .min_w_0()
                                        .child(if voice_validating {
                                            Spinner::new()
                                                .xsmall()
                                                .color(status_color)
                                                .into_any_element()
                                        } else {
                                            div()
                                                .size(title_dot)
                                                .flex_shrink_0()
                                                .rounded_full()
                                                .bg(status_color)
                                                .into_any_element()
                                        })
                                        .child(
                                            div()
                                                .min_w_0()
                                                .line_height(title_line_h)
                                                .text_size(title_font)
                                                .text_color(status_color)
                                                .truncate()
                                                .child(channel_name),
                                        );
                                    let store = store.clone();
                                    hover_button(
                                        "titlebar-active-voice",
                                        HoverButtonKind::Ghost,
                                        move |btn| {
                                            btn.xsmall()
                                                .h(px(24.))
                                                .px_2()
                                                .tooltip(if voice_validating {
                                                    t!("app.voice.validating_path")
                                                } else {
                                                    t!("app.title_bar.focus_voice_channel")
                                                })
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    with_store(&store, cx, |s, cx| {
                                                        s.set_overlay(ActiveOverlay::None, cx);
                                                        s.select_channel(Some(channel_id), cx);
                                                    });
                                                })
                                                .child(pill_content)
                                        },
                                    )
                                }),
                        )
                    },
                ),
        )
}
