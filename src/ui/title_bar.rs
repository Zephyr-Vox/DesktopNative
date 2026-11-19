//! Custom cross-platform desktop window title bar built on `gpui-kit`'s native `TitleBar`.

use crate::app::{ActiveOverlay, AppStore, with_store};
use crate::ui::common::IconLabel;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, TitleBar,
    button::{Button, ButtonVariants as _},
    h_flex,
};
use gpui_kit::{
    App, Entity, IntoElement, ParentElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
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
        Some((ch.id, ch.name.clone()))
    });

    TitleBar::new().child(
        h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .mr_2()
            .overflow_hidden()
            .child(
                div().flex_shrink_0().child(
                    IconLabel::new(IconName::AudioLines, t!("app.name"))
                        .xsmall()
                        .icon_color(cx.theme().primary)
                        .text_color(cx.theme().foreground)
                        .font_semibold()
                        .no_truncate(),
                ),
            )
            .when_some(context_label, |row, label| {
                row.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .flex_shrink_0()
                        .child("/"),
                )
                .child(
                    div()
                        .min_w_0()
                        .line_height(px(16.))
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child(label),
                )
            })
            .when_some(active_voice, |row, (channel_id, channel_name)| {
                row.child(
                    Button::new("titlebar-active-voice")
                        .ghost()
                        .xsmall()
                        .flex_shrink_0()
                        .tooltip(t!("app.title_bar.focus_voice_channel"))
                        .on_click({
                            let store = store.clone();
                            move |_, _, cx| {
                                cx.stop_propagation();
                                with_store(&store, cx, |s, cx| {
                                    s.set_overlay(ActiveOverlay::None, cx);
                                    s.select_channel(Some(channel_id), cx);
                                });
                            }
                        })
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .max_w(px(180.))
                                .min_w_0()
                                .child(
                                    div()
                                        .size(px(6.))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(cx.theme().success),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .line_height(px(16.))
                                        .text_xs()
                                        .text_color(cx.theme().success)
                                        .truncate()
                                        .child(channel_name),
                                ),
                        ),
                )
            }),
    )
}
