//! Appearance, custom workspace wallpaper, localization, window behavior, and shortcut settings page.

use super::{AppSettingsView, hotkey_setting_item, render_setting_slider_control};
use crate::app::with_store;
use crate::i18n::AppLocale;
use crate::ui::components::{
    HoverButtonKind, close_hide_action_label, hover_labeled_button, setting_dropdown_button,
};
use crate::ui::tokens::{
    chrome_surface_bg, floating_capsule_bg, setting_item_row, sidebar_surface_bg, stage_header_bg,
    ui_rem, workspace_card_bg, workspace_divider_border,
};
use client_core::model::{
    CloseWindowBehavior, DEFAULT_BACKGROUND_BLUR_PX, DEFAULT_BACKGROUND_OPACITY,
    LocalAudioSettings, UiScalePreference,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, ThemeMode, h_flex,
    setting::{SettingField, SettingGroup, SettingItem, SettingPage},
    v_flex,
};
use gpui_kit::{
    App, Context, IntoElement, ObjectFit, ParentElement as _, RenderImage, SharedString,
    Styled as _, StyledImage as _, div, img, prelude::FluentBuilder as _,
};
use rust_i18n::t;
use std::sync::Arc;

impl AppSettingsView {
    // Builds the Appearance, Language (`en` / `zh-CN`), and Shortcuts `SettingPage`.
    pub(super) fn build_appearance_page(&self, cx: &Context<Self>) -> SettingPage {
        let store = self.store.clone();
        let defaults = LocalAudioSettings::default();
        let tray_support = self.store.read(cx).tray_support();

        let theme_options = vec![
            (
                SharedString::from("dark"),
                SharedString::from(t!("app.personal_settings.theme_dark").to_string()),
            ),
            (
                SharedString::from("light"),
                SharedString::from(t!("app.personal_settings.theme_light").to_string()),
            ),
        ];
        let locale_options = vec![
            (
                SharedString::from(AppLocale::En.code()),
                SharedString::from(t!("app.personal_settings.lang_en").to_string()),
            ),
            (
                SharedString::from(AppLocale::ZhCn.code()),
                SharedString::from(t!("app.personal_settings.lang_zh_cn").to_string()),
            ),
        ];
        let ui_scale_options: Vec<(SharedString, SharedString)> = UiScalePreference::ALL
            .into_iter()
            .map(|scale| {
                (
                    SharedString::from(scale.as_str()),
                    SharedString::from(scale.label()),
                )
            })
            .collect();
        let ui_scale_title: SharedString = t!("app.personal_settings.ui_scale_label").into();
        let ui_scale_desc: SharedString = t!("app.personal_settings.ui_scale_desc").into();

        let close_behavior_options = vec![
            (
                SharedString::from(CloseWindowBehavior::Ask.as_str()),
                SharedString::from(t!("app.personal_settings.close_behavior_ask").to_string()),
            ),
            (
                SharedString::from(CloseWindowBehavior::HideToTray.as_str()),
                close_hide_action_label(tray_support),
            ),
            (
                SharedString::from(CloseWindowBehavior::Quit.as_str()),
                SharedString::from(t!("app.close_dialog.quit_app").to_string()),
            ),
        ];
        let close_behavior_title: SharedString =
            t!("app.personal_settings.close_behavior_label").into();
        let close_behavior_desc: SharedString =
            t!("app.personal_settings.close_behavior_desc").into();

        let bg_opacity_slider = self.bg_opacity_slider.clone();
        let bg_blur_slider = self.bg_blur_slider.clone();
        let bg_has_image = store.read(cx).background_settings().has_image();
        let bg_image_title: SharedString =
            t!("app.personal_settings.background_image_label").into();
        let bg_image_desc: SharedString = t!("app.personal_settings.background_image_desc").into();
        let bg_opacity_title: SharedString =
            t!("app.personal_settings.background_opacity_label").into();
        let bg_blur_title: SharedString = t!("app.personal_settings.background_blur_label").into();

        let mut background_group = SettingGroup::new()
            .title(t!("app.personal_settings.group_background").to_string())
            .item(
                SettingItem::render({
                    let store = store.clone();
                    let title = bg_image_title.clone();
                    let desc = bg_image_desc.clone();
                    move |options, _, cx| {
                        let size = options.size();
                        let state = store.read(cx);
                        let bg = state.background_settings().clone();
                        let wallpaper = state.workspace_background_image();
                        let importing = state.is_background_importing();
                        let has_image = bg.has_image();

                        let controls = h_flex()
                            .items_center()
                            .gap_2()
                            .flex_shrink_0()
                            .child(hover_labeled_button(
                                "appearance-bg-choose-btn",
                                HoverButtonKind::Outline,
                                IconName::Image,
                                if has_image {
                                    t!("app.personal_settings.background_change")
                                } else {
                                    t!("app.personal_settings.background_choose")
                                },
                                size,
                                importing,
                                {
                                    let store = store.clone();
                                    move |btn| {
                                        btn.on_click(move |_, window, cx| {
                                            with_store(&store, cx, |s, cx| {
                                                s.pick_background_image(window, cx);
                                            });
                                        })
                                    }
                                },
                            ))
                            .when(has_image, |row| {
                                row.child(hover_labeled_button(
                                    "appearance-bg-clear-btn",
                                    HoverButtonKind::DangerOutline,
                                    IconName::Trash,
                                    t!("app.personal_settings.background_clear"),
                                    size,
                                    false,
                                    {
                                        let store = store.clone();
                                        move |btn| {
                                            btn.on_click(move |_, _, cx| {
                                                with_store(&store, cx, |s, cx| {
                                                    s.clear_background_image(cx);
                                                });
                                            })
                                        }
                                    },
                                ))
                            });

                        v_flex()
                            .w_full()
                            .gap_3()
                            .child(setting_item_row(
                                title.clone(),
                                Some(desc.clone()),
                                false,
                                controls,
                                cx,
                            ))
                            .child(render_background_workspace_preview(
                                wallpaper, bg.opacity, cx,
                            ))
                    }
                })
                .id("appearance-background-image")
                .keywords([
                    bg_image_title.to_string(),
                    bg_image_desc.to_string(),
                    "background".to_string(),
                    "wallpaper".to_string(),
                    "image".to_string(),
                ]),
            );

        if bg_has_image {
            background_group = background_group
                .item(
                    SettingItem::new(
                        bg_opacity_title.to_string(),
                        SettingField::render({
                            let store = store.clone();
                            let slider = bg_opacity_slider.clone();
                            move |_, _, cx| {
                                let pct = (store.read(cx).background_settings().opacity * 100.0)
                                    .round() as i32;
                                render_setting_slider_control(&slider, format!("{pct}%"), cx)
                            }
                        })
                        .on_reset(
                            {
                                let store = store.clone();
                                move |cx| {
                                    (store.read(cx).background_settings().opacity
                                        - DEFAULT_BACKGROUND_OPACITY)
                                        .abs()
                                        > 0.005
                                }
                            },
                            {
                                let store = store.clone();
                                let slider = bg_opacity_slider.clone();
                                move |window, cx| {
                                    let default_pct = (DEFAULT_BACKGROUND_OPACITY * 100.0).round();
                                    slider.update(cx, |s, cx| {
                                        s.set_value(default_pct, window, cx);
                                    });
                                    with_store(&store, cx, |s, cx| {
                                        s.set_background_opacity(DEFAULT_BACKGROUND_OPACITY, cx);
                                    });
                                }
                            },
                        ),
                    )
                    .id("appearance-background-opacity"),
                )
                .item(
                    SettingItem::new(
                        bg_blur_title.to_string(),
                        SettingField::render({
                            let store = store.clone();
                            let slider = bg_blur_slider.clone();
                            move |_, _, cx| {
                                let px_val =
                                    store.read(cx).background_settings().blur_px.round() as i32;
                                render_setting_slider_control(&slider, format!("{px_val} px"), cx)
                            }
                        })
                        .on_reset(
                            {
                                let store = store.clone();
                                move |cx| {
                                    (store.read(cx).background_settings().blur_px
                                        - DEFAULT_BACKGROUND_BLUR_PX)
                                        .abs()
                                        > 0.5
                                }
                            },
                            {
                                let store = store.clone();
                                let slider = bg_blur_slider.clone();
                                move |window, cx| {
                                    slider.update(cx, |s, cx| {
                                        s.set_value(DEFAULT_BACKGROUND_BLUR_PX, window, cx);
                                    });
                                    with_store(&store, cx, |s, cx| {
                                        s.set_background_blur(DEFAULT_BACKGROUND_BLUR_PX, cx);
                                    });
                                }
                            },
                        ),
                    )
                    .id("appearance-background-blur"),
                );
        }

        SettingPage::new(t!("app.personal_settings.tab_appearance").to_string())
            .icon(IconName::Languages)
            .default_open(true)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_interface").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.theme_label").to_string(),
                            SettingField::dropdown(
                                theme_options,
                                {
                                    let store = store.clone();
                                    move |cx| match store.read(cx).theme_mode() {
                                        ThemeMode::Dark => "dark".into(),
                                        ThemeMode::Light => "light".into(),
                                    }
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        let mode = if val.as_ref() == "light" {
                                            ThemeMode::Light
                                        } else {
                                            ThemeMode::Dark
                                        };
                                        with_store(&store, cx, |s, cx| {
                                            s.set_theme_mode(mode, cx);
                                        });
                                    }
                                },
                            )
                            .default_value("dark"),
                        )
                        .id("appearance-theme"),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.language_label").to_string(),
                            SettingField::dropdown(
                                locale_options,
                                {
                                    let store = store.clone();
                                    move |cx| store.read(cx).locale().code().into()
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        let loc = AppLocale::from_code(val.as_ref());
                                        with_store(&store, cx, |s, cx| s.set_locale(loc, cx));
                                    }
                                },
                            ),
                        )
                        .id("appearance-language"),
                    )
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = ui_scale_title.clone();
                            let desc = ui_scale_desc.clone();
                            move |options, _, cx| {
                                let current: SharedString =
                                    store.read(cx).ui_scale().as_str().into();
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    setting_dropdown_button(
                                        "appearance-ui-scale-btn",
                                        title.clone(),
                                        ui_scale_options.clone(),
                                        current,
                                        options.size(),
                                        move |val, cx| {
                                            let scale =
                                                UiScalePreference::from_str_key(val.as_ref());
                                            with_store(&store, cx, |s, cx| {
                                                s.set_ui_scale(scale, cx);
                                            });
                                        },
                                    ),
                                    cx,
                                )
                            }
                        })
                        .on_reset(
                            {
                                let store = store.clone();
                                move |cx| store.read(cx).ui_scale() != UiScalePreference::default()
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.set_ui_scale(UiScalePreference::default(), cx);
                                    });
                                }
                            },
                        )
                        .id("appearance-ui-scale")
                        .keywords([
                            ui_scale_title.to_string(),
                            ui_scale_desc.to_string(),
                            "100%".to_string(),
                            "125%".to_string(),
                            "150%".to_string(),
                            "200%".to_string(),
                            "scale".to_string(),
                            "zoom".to_string(),
                        ]),
                    ),
            )
            .group(background_group)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_window").to_string())
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = close_behavior_title.clone();
                            let desc = close_behavior_desc.clone();
                            move |options, _, cx| {
                                let current: SharedString =
                                    store.read(cx).close_window_behavior().as_str().into();
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    setting_dropdown_button(
                                        "window-close-behavior-btn",
                                        title.clone(),
                                        close_behavior_options.clone(),
                                        current,
                                        options.size(),
                                        move |val, cx| {
                                            let behavior =
                                                CloseWindowBehavior::from_str_key(val.as_ref());
                                            with_store(&store, cx, |s, cx| {
                                                s.set_close_window_behavior(behavior, cx);
                                            });
                                        },
                                    ),
                                    cx,
                                )
                            }
                        })
                        .on_reset(
                            {
                                let store = store.clone();
                                move |cx| {
                                    store.read(cx).close_window_behavior()
                                        != CloseWindowBehavior::default()
                                }
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.set_close_window_behavior(
                                            CloseWindowBehavior::default(),
                                            cx,
                                        );
                                    });
                                }
                            },
                        )
                        .id("window-close-behavior"),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_shortcuts").to_string())
                    .item(hotkey_setting_item(
                        "shortcuts-mute",
                        "mute",
                        t!("app.personal_settings.mute_hotkey").to_string(),
                        false,
                        defaults.mute_hotkey.clone(),
                        store.clone(),
                        |a| a.mute_hotkey.as_str(),
                        |a, val| a.mute_hotkey = val,
                    ))
                    .item(hotkey_setting_item(
                        "shortcuts-deafen",
                        "deafen",
                        t!("app.personal_settings.deafen_hotkey").to_string(),
                        false,
                        defaults.deafen_hotkey,
                        store,
                        |a| a.deafen_hotkey.as_str(),
                        |a, val| a.deafen_hotkey = val,
                    )),
            )
    }
}

// Renders a miniature voice participant tile inside the Appearance background preview window.
fn preview_voice_card_tile(
    wallpaper_opacity: Option<f32>,
    name_width: f32,
    strong_tint: gpui_kit::Hsla,
    bar_tint: gpui_kit::Hsla,
    cx: &App,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .h(ui_rem(58.))
        .rounded_md()
        .bg(workspace_card_bg(wallpaper_opacity, cx))
        .items_center()
        .justify_center()
        .gap_1p5()
        .child(div().size(ui_rem(18.)).rounded_full().bg(strong_tint))
        .child(
            div()
                .w(ui_rem(name_width))
                .h(ui_rem(4.))
                .rounded_full()
                .bg(bar_tint),
        )
}

// Renders a live 1.80:1 (`1440×800`-proportioned) miniature desktop workspace preview centered
// inside the setting card, mirroring the real translucent chrome, sidebars, 2×2 voice cards,
// and floating capsule over the active wallpaper (or an empty state).
fn render_background_workspace_preview(
    wallpaper: Option<Arc<RenderImage>>,
    opacity: f32,
    cx: &App,
) -> impl IntoElement {
    let has_wallpaper = wallpaper.is_some();
    let wallpaper_opacity = has_wallpaper.then_some(opacity);
    let bar_tint = cx.theme().muted_foreground.opacity(0.28);
    let strong_tint = cx.theme().muted_foreground.opacity(0.42);
    let border = workspace_divider_border(wallpaper_opacity, cx);

    let mini_window = v_flex()
        .relative()
        .w(ui_rem(432.))
        .max_w_full()
        .h(ui_rem(240.))
        .rounded_lg()
        .overflow_hidden()
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
        .when_some(wallpaper, |box_el, image| {
            box_el.child(
                div().absolute().inset_0().child(
                    img(image)
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .opacity(opacity),
                ),
            )
        })
        // Miniature L0 title bar
        .child(
            h_flex()
                .w_full()
                .h(ui_rem(16.))
                .px_2()
                .items_center()
                .justify_between()
                .bg(chrome_surface_bg(wallpaper_opacity, cx))
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .w(ui_rem(38.))
                        .h(ui_rem(4.))
                        .rounded_full()
                        .bg(strong_tint),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(div().size(ui_rem(4.)).rounded_full().bg(bar_tint))
                        .child(div().size(ui_rem(4.)).rounded_full().bg(bar_tint))
                        .child(div().size(ui_rem(4.)).rounded_full().bg(bar_tint)),
                ),
        )
        // Miniature 3-column workspace row
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                // Miniature L0 server rail
                .child(
                    v_flex()
                        .w(ui_rem(24.))
                        .h_full()
                        .py_2()
                        .gap_1p5()
                        .items_center()
                        .bg(chrome_surface_bg(wallpaper_opacity, cx))
                        .border_r_1()
                        .border_color(border)
                        .child(div().size(ui_rem(12.)).rounded_sm().bg(strong_tint))
                        .child(div().size(ui_rem(12.)).rounded_sm().bg(bar_tint))
                        .child(div().size(ui_rem(12.)).rounded_sm().bg(bar_tint)),
                )
                // Miniature L1 channel sidebar
                .child(
                    v_flex()
                        .w(ui_rem(76.))
                        .h_full()
                        .p_2()
                        .gap_1p5()
                        .bg(sidebar_surface_bg(wallpaper_opacity, cx))
                        .border_r_1()
                        .border_color(border)
                        .child(
                            div()
                                .w(ui_rem(44.))
                                .h(ui_rem(5.))
                                .rounded_full()
                                .bg(strong_tint),
                        )
                        .child(
                            div()
                                .w(ui_rem(54.))
                                .h(ui_rem(4.))
                                .rounded_full()
                                .bg(bar_tint),
                        )
                        .child(
                            div()
                                .w(ui_rem(46.))
                                .h(ui_rem(4.))
                                .rounded_full()
                                .bg(bar_tint),
                        )
                        .child(
                            div()
                                .w(ui_rem(52.))
                                .h(ui_rem(4.))
                                .rounded_full()
                                .bg(bar_tint),
                        )
                        .child(
                            div()
                                .w(ui_rem(38.))
                                .h(ui_rem(4.))
                                .rounded_full()
                                .bg(bar_tint),
                        ),
                )
                // Miniature L2 center stage
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(
                            h_flex()
                                .w_full()
                                .h(ui_rem(18.))
                                .px_2()
                                .items_center()
                                .bg(stage_header_bg(wallpaper_opacity, cx))
                                .border_b_1()
                                .border_color(border)
                                .child(
                                    div()
                                        .w(ui_rem(48.))
                                        .h(ui_rem(4.))
                                        .rounded_full()
                                        .bg(strong_tint),
                                ),
                        )
                        .child(if has_wallpaper {
                            v_flex()
                                .flex_1()
                                .w_full()
                                .p_2p5()
                                .gap_2()
                                .justify_between()
                                .child(
                                    div().flex_1().w_full().flex().items_center().child(
                                        div()
                                            .grid()
                                            .grid_cols(2)
                                            .w_full()
                                            .gap_2()
                                            .child(preview_voice_card_tile(
                                                wallpaper_opacity,
                                                34.0,
                                                strong_tint,
                                                bar_tint,
                                                cx,
                                            ))
                                            .child(preview_voice_card_tile(
                                                wallpaper_opacity,
                                                28.0,
                                                strong_tint,
                                                bar_tint,
                                                cx,
                                            ))
                                            .child(preview_voice_card_tile(
                                                wallpaper_opacity,
                                                30.0,
                                                strong_tint,
                                                bar_tint,
                                                cx,
                                            ))
                                            .child(preview_voice_card_tile(
                                                wallpaper_opacity,
                                                26.0,
                                                strong_tint,
                                                bar_tint,
                                                cx,
                                            )),
                                    ),
                                )
                                .child(
                                    h_flex().w_full().justify_center().child(
                                        h_flex()
                                            .h(ui_rem(20.))
                                            .px_2p5()
                                            .gap_1p5()
                                            .items_center()
                                            .rounded_md()
                                            .bg(floating_capsule_bg(wallpaper_opacity, cx))
                                            .border_1()
                                            .border_color(border)
                                            .child(
                                                div()
                                                    .w(ui_rem(22.))
                                                    .h(ui_rem(4.))
                                                    .rounded_full()
                                                    .bg(strong_tint),
                                            )
                                            .child(div().size(ui_rem(8.)).rounded_sm().bg(bar_tint))
                                            .child(div().size(ui_rem(8.)).rounded_sm().bg(bar_tint))
                                            .child(
                                                div().size(ui_rem(8.)).rounded_sm().bg(bar_tint),
                                            ),
                                    ),
                                )
                                .into_any_element()
                        } else {
                            v_flex()
                                .flex_1()
                                .w_full()
                                .items_center()
                                .justify_center()
                                .gap_1p5()
                                .child(
                                    Icon::new(IconName::Image)
                                        .size(ui_rem(20.))
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!(
                                            "app.personal_settings.background_empty_preview"
                                        )),
                                )
                                .into_any_element()
                        }),
                )
                // Miniature L1 right member sidebar
                .child(
                    v_flex()
                        .w(ui_rem(72.))
                        .h_full()
                        .p_2()
                        .gap_1p5()
                        .bg(sidebar_surface_bg(wallpaper_opacity, cx))
                        .border_l_1()
                        .border_color(border)
                        .child(
                            div()
                                .w(ui_rem(28.))
                                .h(ui_rem(4.))
                                .rounded_full()
                                .bg(bar_tint),
                        )
                        .children([34.0_f32, 28.0, 38.0, 26.0].into_iter().map(|w| {
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(div().size(ui_rem(8.)).rounded_full().bg(strong_tint))
                                .child(div().w(ui_rem(w)).h(ui_rem(4.)).rounded_full().bg(bar_tint))
                        })),
                ),
        );

    h_flex()
        .w_full()
        .py_2()
        .justify_center()
        .items_center()
        .child(mini_window)
}
