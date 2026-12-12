//! Full-screen client-local App Settings overlay built on `gpui-kit`'s native `Settings` component.

use crate::app::{ActiveOverlay, AppSettingsTab, AppStore, with_store};
use crate::i18n::AppLocale;
use crate::ui::components::{
    audio_device_label, close_hide_action_label, labeled_button, setting_dropdown_button,
};
use crate::ui::tokens::{
    SETTINGS_SIDEBAR_MAX_WIDTH, SETTINGS_SIDEBAR_MIN_WIDTH, SETTINGS_SIDEBAR_WIDTH, header_bar,
    section_heading, setting_item_row, tabular_numerals,
};
use client_core::model::{CloseWindowBehavior, LocalAudioSettings, LocalInputMode};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Size, ThemeMode,
    group_box::GroupBoxVariant,
    h_flex,
    setting::{
        SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, SettingSection,
        Settings, SettingsState,
    },
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    AppContext as _, Axis, Context, Entity, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, div, px,
};
use rust_i18n::t;

/// Full-screen overlay view for client-local audio, appearance, language, and shortcut preferences.
pub struct AppSettingsView {
    store: Entity<AppStore>,
    settings_state: Entity<SettingsState>,
    vad_slider: Entity<SliderState>,
    last_synced_tab: Option<AppSettingsTab>,
    _subscriptions: Vec<Subscription>,
}

impl AppSettingsView {
    /// Creates a new [`AppSettingsView`] backed by `gpui-kit`'s [`Settings`].
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let local_audio = store.read(cx).local_audio().clone();
        let settings_state = cx.new(|cx| SettingsState::new(window, cx));
        let vad_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(local_audio.vad_threshold)
        });
        let vad_sub = cx.subscribe(&vad_slider, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let threshold = val.end();
                    with_store(&store, cx, |s, cx| {
                        s.update_local_audio(|audio| audio.vad_threshold = threshold, cx);
                    });
                }
            }
        });
        let settings_sub = cx.observe(&settings_state, |_, _, cx| cx.notify());
        let store_sub = cx.observe(&store, |_, _, cx| cx.notify());

        Self {
            store,
            settings_state,
            vad_slider,
            last_synced_tab: None,
            _subscriptions: vec![vad_sub, settings_sub, store_sub],
        }
    }

    // Synchronizes externally requested overlay tab selection with `SettingsState`.
    fn sync_selected_page(&mut self, requested_tab: AppSettingsTab, cx: &mut Context<Self>) {
        if self.last_synced_tab == Some(requested_tab) {
            return;
        }
        self.last_synced_tab = Some(requested_tab);

        let page_ix = match requested_tab {
            AppSettingsTab::Audio => 0,
            AppSettingsTab::Appearance => 1,
        };
        self.settings_state.update(cx, |state, cx| {
            state.set_selected_index(
                SelectIndex {
                    page_ix,
                    group_ix: None,
                },
                cx,
            );
        });
    }

    // Builds the client-local Voice & Audio `SettingPage` with native dropdowns, switches, and reset support.
    fn build_audio_page(&self, cx: &Context<Self>) -> SettingPage {
        let store = self.store.clone();
        let vad_slider = self.vad_slider.clone();
        let defaults = LocalAudioSettings::default();
        let is_vad = self.store.read(cx).local_audio().input_mode == LocalInputMode::Vad;

        let input_devices: Vec<(SharedString, SharedString)> = self
            .store
            .read(cx)
            .input_devices()
            .iter()
            .map(|dev| (SharedString::from(dev.id.clone()), audio_device_label(dev)))
            .collect();
        let output_devices: Vec<(SharedString, SharedString)> = self
            .store
            .read(cx)
            .output_devices()
            .iter()
            .map(|dev| (SharedString::from(dev.id.clone()), audio_device_label(dev)))
            .collect();
        let mode_options = vec![
            (
                SharedString::from("vad"),
                SharedString::from(t!("app.personal_settings.mode_vad").to_string()),
            ),
            (
                SharedString::from("ptt"),
                SharedString::from(t!("app.personal_settings.mode_ptt").to_string()),
            ),
        ];
        let ptime_options: Vec<(SharedString, SharedString)> = [10_u16, 20, 40, 60]
            .into_iter()
            .map(|ms| {
                (
                    SharedString::from(ms.to_string()),
                    SharedString::from(format!("{ms} ms")),
                )
            })
            .collect();

        let mut capture_group = SettingGroup::new()
            .title(t!("app.personal_settings.group_capture").to_string())
            .item(
                SettingItem::new(
                    t!("app.personal_settings.input_mode").to_string(),
                    SettingField::dropdown(
                        mode_options,
                        {
                            let store = store.clone();
                            move |cx| match store.read(cx).local_audio().input_mode {
                                LocalInputMode::Vad => "vad".into(),
                                LocalInputMode::PushToTalk => "ptt".into(),
                            }
                        },
                        {
                            let store = store.clone();
                            move |val, cx| {
                                let mode = if val.as_ref() == "ptt" {
                                    LocalInputMode::PushToTalk
                                } else {
                                    LocalInputMode::Vad
                                };
                                with_store(&store, cx, |s, cx| {
                                    s.update_local_audio(|a| a.input_mode = mode, cx);
                                });
                            }
                        },
                    )
                    .default_value("vad"),
                )
                .id("audio-input-mode"),
            );

        if is_vad {
            capture_group = capture_group.item(
                SettingItem::new(
                    t!("app.personal_settings.vad_threshold").to_string(),
                    SettingField::render({
                        let store = store.clone();
                        let vad_slider = vad_slider.clone();
                        move |_, _, cx| {
                            let val = store.read(cx).local_audio().vad_threshold;
                            h_flex()
                                .w_64()
                                .items_center()
                                .gap_3()
                                .child(div().flex_1().child(Slider::new(&vad_slider).horizontal()))
                                .child(
                                    div()
                                        .w(px(38.))
                                        .text_right()
                                        .text_xs()
                                        .font_features(tabular_numerals())
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("{}%", val.round() as i32)),
                                )
                        }
                    })
                    .on_reset(
                        {
                            let store = store.clone();
                            let default_vad = defaults.vad_threshold;
                            move |cx| {
                                (store.read(cx).local_audio().vad_threshold - default_vad).abs()
                                    > 0.5
                            }
                        },
                        {
                            let store = store.clone();
                            let vad_slider = vad_slider.clone();
                            let default_vad = defaults.vad_threshold;
                            move |window, cx| {
                                vad_slider.update(cx, |slider, cx| {
                                    slider.set_value(default_vad, window, cx);
                                });
                                with_store(&store, cx, |s, cx| {
                                    s.update_local_audio(|a| a.vad_threshold = default_vad, cx);
                                });
                            }
                        },
                    ),
                )
                .id("audio-vad-threshold"),
            );
        } else {
            capture_group = capture_group.item(
                SettingItem::new(
                    t!("app.personal_settings.ptt_hotkey").to_string(),
                    SettingField::input(
                        {
                            let store = store.clone();
                            move |cx| store.read(cx).local_audio().ptt_hotkey.clone().into()
                        },
                        {
                            let store = store.clone();
                            move |val, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.update_local_audio(|a| a.ptt_hotkey = val.to_string(), cx);
                                });
                            }
                        },
                    )
                    .default_value(defaults.ptt_hotkey.clone()),
                )
                .id("audio-ptt-hotkey"),
            );
        }

        let opus_title: SharedString = t!("app.personal_settings.opus_ptime").into();
        let opus_desc: SharedString = t!("app.personal_settings.opus_ptime_desc").into();
        let default_ptime = defaults.opus_ptime_ms;
        capture_group = capture_group.item(
            SettingItem::render({
                let store = store.clone();
                let title = opus_title.clone();
                let desc = opus_desc.clone();
                move |options, _, cx| {
                    let current: SharedString = store
                        .read(cx)
                        .local_audio()
                        .opus_ptime_ms
                        .to_string()
                        .into();
                    let store = store.clone();
                    setting_item_row(
                        title.clone(),
                        Some(desc.clone()),
                        false,
                        setting_dropdown_button(
                            "audio-opus-ptime-btn",
                            title.clone(),
                            ptime_options.clone(),
                            current,
                            options.size(),
                            move |val, cx| {
                                if let Ok(ms) = val.parse::<u16>() {
                                    with_store(&store, cx, |s, cx| {
                                        s.update_local_audio(|a| a.opus_ptime_ms = ms, cx);
                                    });
                                }
                            },
                        ),
                        cx,
                    )
                }
            })
            .on_reset(
                {
                    let store = store.clone();
                    move |cx| store.read(cx).local_audio().opus_ptime_ms != default_ptime
                },
                {
                    let store = store.clone();
                    move |_, cx| {
                        with_store(&store, cx, |s, cx| {
                            s.update_local_audio(|a| a.opus_ptime_ms = default_ptime, cx);
                        });
                    }
                },
            )
            .id("audio-opus-ptime")
            .keywords([
                opus_title.to_string(),
                opus_desc.to_string(),
                "Opus".to_string(),
            ]),
        );

        SettingPage::new(t!("app.personal_settings.tab_audio").to_string())
            .icon(IconName::Headphones)
            .default_open(true)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_devices").to_string())
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.input_device").to_string(),
                            SettingField::dropdown(
                                input_devices,
                                {
                                    let store = store.clone();
                                    move |cx| {
                                        store.read(cx).local_audio().input_device.clone().into()
                                    }
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(
                                                |a| a.input_device = val.to_string(),
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )
                            .default_value(defaults.input_device.clone()),
                        )
                        .id("audio-input-device"),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.output_device").to_string(),
                            SettingField::dropdown(
                                output_devices,
                                {
                                    let store = store.clone();
                                    move |cx| {
                                        store.read(cx).local_audio().output_device.clone().into()
                                    }
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(
                                                |a| a.output_device = val.to_string(),
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )
                            .default_value(defaults.output_device.clone()),
                        )
                        .id("audio-output-device"),
                    ),
            )
            .group(capture_group)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_processing").to_string())
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.auto_overload_downgrade").into();
                        let desc: SharedString =
                            t!("app.personal_settings.auto_overload_downgrade_desc").into();
                        let default_val = defaults.auto_overload_downgrade;
                        SettingItem::render({
                            let store = store.clone();
                            let title = title.clone();
                            let desc = desc.clone();
                            move |_, _, cx| {
                                let checked = store.read(cx).local_audio().auto_overload_downgrade;
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    Switch::new("audio-overload-downgrade-sw")
                                        .checked(checked)
                                        .on_change(move |val, _, cx| {
                                            let val = *val;
                                            with_store(&store, cx, |s, cx| {
                                                s.update_local_audio(
                                                    |a| a.auto_overload_downgrade = val,
                                                    cx,
                                                );
                                            });
                                        }),
                                    cx,
                                )
                            }
                        })
                        .on_reset(
                            {
                                let store = store.clone();
                                move |cx| {
                                    store.read(cx).local_audio().auto_overload_downgrade
                                        != default_val
                                }
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.update_local_audio(
                                            |a| a.auto_overload_downgrade = default_val,
                                            cx,
                                        );
                                    });
                                }
                            },
                        )
                        .id("audio-overload-downgrade")
                        .keywords([title.to_string(), desc.to_string()])
                    })
                    .item({
                        let title: SharedString = t!("app.personal_settings.ai_ns_label").into();
                        let desc: SharedString = t!("app.personal_settings.ai_ns_desc").into();
                        let default_val = defaults.ai_noise_suppression;
                        SettingItem::render({
                            let store = store.clone();
                            let title = title.clone();
                            let desc = desc.clone();
                            move |_, _, cx| {
                                let checked = store.read(cx).local_audio().ai_noise_suppression;
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    Switch::new("audio-ai-ns-sw").checked(checked).on_change(
                                        move |val, _, cx| {
                                            let val = *val;
                                            with_store(&store, cx, |s, cx| {
                                                s.update_local_audio(
                                                    |a| a.ai_noise_suppression = val,
                                                    cx,
                                                );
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
                                    store.read(cx).local_audio().ai_noise_suppression != default_val
                                }
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.update_local_audio(
                                            |a| a.ai_noise_suppression = default_val,
                                            cx,
                                        );
                                    });
                                }
                            },
                        )
                        .id("audio-ai-ns")
                        .keywords([
                            title.to_string(),
                            desc.to_string(),
                            "AI".to_string(),
                        ])
                    })
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.aec_label").to_string(),
                            SettingField::switch(
                                {
                                    let store = store.clone();
                                    move |cx| store.read(cx).local_audio().aec_enabled
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(|a| a.aec_enabled = val, cx);
                                        });
                                    }
                                },
                            )
                            .default_value(defaults.aec_enabled),
                        )
                        .id("audio-aec"),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.ns_label").to_string(),
                            SettingField::switch(
                                {
                                    let store = store.clone();
                                    move |cx| store.read(cx).local_audio().ns_enabled
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(|a| a.ns_enabled = val, cx);
                                        });
                                    }
                                },
                            )
                            .default_value(defaults.ns_enabled),
                        )
                        .id("audio-ns"),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.agc_label").to_string(),
                            SettingField::switch(
                                {
                                    let store = store.clone();
                                    move |cx| store.read(cx).local_audio().agc_enabled
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(|a| a.agc_enabled = val, cx);
                                        });
                                    }
                                },
                            )
                            .default_value(defaults.agc_enabled),
                        )
                        .id("audio-agc"),
                    ),
            )
    }

    // Builds the Appearance, Language (`en` / `zh-CN`), and Shortcuts `SettingPage`.
    fn build_appearance_page(&self, cx: &Context<Self>) -> SettingPage {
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
                    ),
            )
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
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.mute_hotkey").to_string(),
                            SettingField::input(
                                {
                                    let store = store.clone();
                                    move |cx| {
                                        store.read(cx).local_audio().mute_hotkey.clone().into()
                                    }
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(
                                                |a| a.mute_hotkey = val.to_string(),
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )
                            .default_value(defaults.mute_hotkey.clone()),
                        )
                        .layout(Axis::Horizontal)
                        .id("shortcuts-mute"),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.deafen_hotkey").to_string(),
                            SettingField::input(
                                {
                                    let store = store.clone();
                                    move |cx| {
                                        store.read(cx).local_audio().deafen_hotkey.clone().into()
                                    }
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(
                                                |a| a.deafen_hotkey = val.to_string(),
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )
                            .default_value(defaults.deafen_hotkey),
                        )
                        .layout(Axis::Horizontal)
                        .id("shortcuts-deafen"),
                    ),
            )
    }
}

impl Render for AppSettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let requested_tab = match self.store.read(cx).active_overlay() {
            ActiveOverlay::AppSettings(tab) => tab,
            _ => AppSettingsTab::Audio,
        };
        self.sync_selected_page(requested_tab, cx);

        let settings = Settings::new("client-app-settings")
            .state(&self.settings_state)
            .with_group_variant(GroupBoxVariant::Outline)
            .sidebar_width(SETTINGS_SIDEBAR_WIDTH)
            .sidebar_size_range(SETTINGS_SIDEBAR_MIN_WIDTH..SETTINGS_SIDEBAR_MAX_WIDTH)
            .section(
                SettingSection::new(t!("app.personal_settings.section_client").to_string())
                    .page(self.build_audio_page(cx))
                    .page(self.build_appearance_page(cx)),
            );

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                header_bar(cx)
                    .child(section_heading(t!("app.personal_settings.title")))
                    .child(
                        labeled_button(
                            "app-settings-close",
                            IconName::X,
                            t!("app.common.close"),
                            Size::Small,
                        )
                        .outline()
                        .on_click({
                            let store = self.store.clone();
                            move |_, _, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_overlay(ActiveOverlay::None, cx);
                                });
                            }
                        }),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().child(settings))
    }
}
