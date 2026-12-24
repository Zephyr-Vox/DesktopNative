//! Voice and audio device, input-mode, codec, and DSP settings page.

use super::{AppSettingsView, hotkey_setting_item, render_setting_slider_control};
use crate::app::with_store;
use crate::ui::components::{
    ai_noise_suppression_label, audio_device_label, desktop_quick_source_label,
    desktop_source_icon, noise_suppression_label, setting_dropdown_button, status_dot,
};
use crate::ui::tokens::{setting_item_row, tabular_numerals, ui_px, ui_rem};
use client_core::model::{
    DesktopQuickSource, LocalAiNoiseSuppressionMode, LocalAudioSettings, LocalInputMode,
    LocalNoiseSuppressionLevel, VAD_METER_MAX_DBFS, VAD_METER_MIN_DBFS, desktop_executable_matches,
    normalize_vad_threshold_dbfs, resolve_quick_source_window,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _,
    checkbox::Checkbox,
    h_flex,
    setting::{SettingField, SettingGroup, SettingItem, SettingPage},
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Styled as _,
    div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

impl AppSettingsView {
    // Builds the client-local Voice & Audio `SettingPage` with native dropdowns, switches, and reset support.
    pub(super) fn build_audio_page(&self, cx: &Context<Self>) -> SettingPage {
        let store = self.store.clone();
        let input_vol_slider = self.input_vol_slider.clone();
        let output_vol_slider = self.output_vol_slider.clone();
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
        let ns_options: Vec<(SharedString, SharedString)> = LocalNoiseSuppressionLevel::ALL
            .into_iter()
            .map(|level| {
                (
                    SharedString::from(level.as_str()),
                    noise_suppression_label(level),
                )
            })
            .collect();
        let ai_ns_options: Vec<(SharedString, SharedString)> = LocalAiNoiseSuppressionMode::ALL
            .into_iter()
            .map(|mode| {
                (
                    SharedString::from(mode.as_str()),
                    ai_noise_suppression_label(mode),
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
                            let val = normalize_vad_threshold_dbfs(
                                store.read(cx).local_audio().vad_threshold,
                            );
                            render_setting_slider_control(
                                &vad_slider,
                                format!("{} dB", val.round() as i32),
                                cx,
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
            capture_group = capture_group.item(hotkey_setting_item(
                "audio-ptt-hotkey",
                "ptt",
                t!("app.personal_settings.ptt_hotkey").to_string(),
                true,
                defaults.ptt_hotkey.clone(),
                store.clone(),
                |a| a.ptt_hotkey.as_str(),
                |a, val| a.ptt_hotkey = val,
            ));
        }

        capture_group = capture_group.item(
            SettingItem::new(
                t!("app.personal_settings.input_level_label").to_string(),
                SettingField::render({
                    let store = store.clone();
                    move |_, _, cx| {
                        let store_ref = store.read(cx);
                        let audio = store_ref.local_audio();
                        let active_sid = store_ref.active_server_id();
                        let snap = store_ref.snapshot();
                        let local_joined = snap.and_then(|s| s.local_voice_channel_id()).is_some();
                        let self_uid = snap.map(|s| s.self_state.id);
                        let telemetry = store_ref.telemetry().read(cx);
                        let input_dbfs = telemetry.local_input_dbfs();
                        let local_speaking = local_joined
                            && !audio.is_mic_muted()
                            && !store_ref.is_self_server_muted_voice()
                            && self_uid.is_some_and(|uid| telemetry.is_speaking(active_sid, uid));

                        if !local_joined && input_dbfs.is_none() {
                            return div()
                                .w_64()
                                .text_right()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(
                                    t!("app.personal_settings.input_level_standby_hint")
                                        .to_string(),
                                )
                                .into_any_element();
                        }

                        let span = (VAD_METER_MAX_DBFS - VAD_METER_MIN_DBFS).max(1.0);
                        let level_ratio = input_dbfs
                            .map(|db| ((db - VAD_METER_MIN_DBFS) / span).clamp(0.0, 1.0))
                            .unwrap_or(0.0);
                        let threshold_ratio = if audio.input_mode == LocalInputMode::Vad {
                            let enter_db = normalize_vad_threshold_dbfs(audio.vad_threshold);
                            Some(((enter_db - VAD_METER_MIN_DBFS) / span).clamp(0.0, 1.0))
                        } else {
                            None
                        };
                        let bar_w_px = f32::from(ui_px(204.0, cx));
                        let fill_w = px((level_ratio * bar_w_px).round());
                        let level_label = input_dbfs
                            .map(|db| format!("{:.0} dB", db.clamp(-99.0, 0.0)))
                            .unwrap_or_else(|| "-- dB".to_string());

                        h_flex()
                            .w_64()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .relative()
                                    .flex_shrink_0()
                                    .w(px(bar_w_px))
                                    .h(ui_rem(10.))
                                    .rounded_full()
                                    .bg(cx.theme().secondary)
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .overflow_hidden()
                                    .child(div().h_full().w(fill_w).rounded_full().bg(
                                        if local_speaking {
                                            cx.theme().success
                                        } else {
                                            cx.theme().primary.opacity(0.65)
                                        },
                                    ))
                                    .when_some(threshold_ratio, |track, ratio| {
                                        let left_px = (ratio * (bar_w_px - 2.0)).round();
                                        track.child(
                                            div()
                                                .absolute()
                                                .top_0()
                                                .bottom_0()
                                                .left(px(left_px))
                                                .w(px(2.))
                                                .bg(cx.theme().foreground),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(ui_rem(44.))
                                    .text_right()
                                    .text_xs()
                                    .font_features(tabular_numerals())
                                    .text_color(if local_speaking {
                                        cx.theme().success
                                    } else {
                                        cx.theme().muted_foreground
                                    })
                                    .child(level_label),
                            )
                            .into_any_element()
                    }
                }),
            )
            .id("audio-input-level"),
        );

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
                            SettingField::scrollable_dropdown(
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
                            t!("app.voice.input_volume").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                let slider = input_vol_slider.clone();
                                move |_, _, cx| {
                                    let val = store.read(cx).local_audio().input_volume;
                                    render_setting_slider_control(
                                        &slider,
                                        format!("{}%", val.round() as i32),
                                        cx,
                                    )
                                }
                            })
                            .on_reset(
                                {
                                    let store = store.clone();
                                    let default_vol = defaults.input_volume;
                                    move |cx| {
                                        (store.read(cx).local_audio().input_volume - default_vol)
                                            .abs()
                                            > 0.5
                                    }
                                },
                                {
                                    let store = store.clone();
                                    let slider = input_vol_slider.clone();
                                    let default_vol = defaults.input_volume;
                                    move |window, cx| {
                                        slider.update(cx, |s, cx| {
                                            s.set_value(default_vol, window, cx);
                                        });
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(
                                                |a| a.input_volume = default_vol,
                                                cx,
                                            );
                                        });
                                    }
                                },
                            ),
                        )
                        .id("audio-input-volume"),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.output_device").to_string(),
                            SettingField::scrollable_dropdown(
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
                    )
                    .item(
                        SettingItem::new(
                            t!("app.voice.output_volume").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                let slider = output_vol_slider.clone();
                                move |_, _, cx| {
                                    let val = store.read(cx).local_audio().output_volume;
                                    render_setting_slider_control(
                                        &slider,
                                        format!("{}%", val.round() as i32),
                                        cx,
                                    )
                                }
                            })
                            .on_reset(
                                {
                                    let store = store.clone();
                                    let default_vol = defaults.output_volume;
                                    move |cx| {
                                        (store.read(cx).local_audio().output_volume - default_vol)
                                            .abs()
                                            > 0.5
                                    }
                                },
                                {
                                    let store = store.clone();
                                    let slider = output_vol_slider.clone();
                                    let default_vol = defaults.output_volume;
                                    move |window, cx| {
                                        slider.update(cx, |s, cx| {
                                            s.set_value(default_vol, window, cx);
                                        });
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(
                                                |a| a.output_volume = default_vol,
                                                cx,
                                            );
                                        });
                                    }
                                },
                            ),
                        )
                        .id("audio-output-volume"),
                    )
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.ui_sounds_label").into();
                        let desc: SharedString = t!("app.personal_settings.ui_sounds_desc").into();
                        SettingItem::render({
                            let store = store.clone();
                            let title = title.clone();
                            let desc = desc.clone();
                            move |_, _, cx| {
                                let checked = store.read(cx).ui_sounds_enabled();
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    Switch::new("audio-ui-sounds-sw").checked(checked).on_change(
                                        move |val, _, cx| {
                                            let val = *val;
                                            with_store(&store, cx, |s, cx| {
                                                s.set_ui_sounds_enabled(val, cx);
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
                                move |cx| !store.read(cx).ui_sounds_enabled()
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.set_ui_sounds_enabled(true, cx);
                                    });
                                }
                            },
                        )
                        .id("audio-ui-sounds")
                        .keywords([title.to_string(), desc.to_string()])
                    }),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_desktop_sources").to_string())
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.quick_sources_label").into();
                        let desc: SharedString =
                            t!("app.personal_settings.quick_sources_desc").into();
                        let store_render = store.clone();

                        SettingItem::render({
                            let title = title.clone();
                            let desc = desc.clone();
                            move |_, _, cx| {
                                let state = store_render.read(cx);
                                let enabled_presets = &state.local_audio().desktop_quick_sources;
                                let running_windows = state.running_audio_windows();
                                let catalog = DesktopQuickSource::catalog_presets();

                                v_flex()
                                    .w_full()
                                    .gap_3()
                                    .child(
                                        v_flex()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .line_height(ui_rem(20.))
                                                    .child(title.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .line_height(ui_rem(16.))
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(desc.clone()),
                                            ),
                                    )
                                    .child(v_flex().w_full().children(
                                        catalog.into_iter().enumerate().map(|(idx, preset)| {
                                            let checked = enabled_presets.iter().any(|item| {
                                                desktop_executable_matches(
                                                    &item.executable,
                                                    &preset.executable,
                                                )
                                            });
                                            let is_running = resolve_quick_source_window(
                                                &preset,
                                                running_windows,
                                                None,
                                            )
                                            .is_some();
                                            let label = desktop_quick_source_label(&preset);
                                            let icon = desktop_source_icon(preset.kind);
                                            let store_toggle = store_render.clone();
                                            let preset_toggle = preset.clone();

                                            h_flex()
                                                .id(("quick-src-cfg-row", idx))
                                                .w_full()
                                                .gap_2()
                                                .items_center()
                                                .justify_between()
                                                .when(idx > 0, |row| {
                                                    row.mt_2()
                                                        .pt_2()
                                                        .border_t_1()
                                                        .border_color(cx.theme().border)
                                                })
                                                .child(
                                                    h_flex()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            Icon::new(icon)
                                                                .small()
                                                                .flex_shrink_0()
                                                                .text_color(
                                                                    cx.theme().muted_foreground,
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .truncate()
                                                                .text_sm()
                                                                .child(label),
                                                        )
                                                        .when(is_running, |row| {
                                                            row.child(
                                                                h_flex()
                                                                    .flex_shrink_0()
                                                                    .items_center()
                                                                    .gap_1()
                                                                    .child(status_dot(
                                                                        cx.theme().success,
                                                                        ui_rem(6.),
                                                                    ))
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .text_color(
                                                                                cx.theme().success,
                                                                            )
                                                                            .child(t!(
                                                                                "app.personal_settings.quick_sources_running_badge"
                                                                            )),
                                                                    ),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div().flex_shrink_0().child(
                                                        Checkbox::new(("quick-src-check", idx))
                                                            .checked(checked)
                                                            .on_change(move |val, _, cx| {
                                                                let preset_toggle =
                                                                    preset_toggle.clone();
                                                                with_store(
                                                                    &store_toggle,
                                                                    cx,
                                                                    |s, cx| {
                                                                        s.set_desktop_quick_source_enabled(
                                                                            preset_toggle,
                                                                            *val,
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            }),
                                                    ),
                                                )
                                        }),
                                    ))
                            }
                        })
                        .on_reset(
                            {
                                let store = store.clone();
                                move |cx| {
                                    let presets = &store.read(cx).local_audio().desktop_quick_sources;
                                    let defaults = DesktopQuickSource::default_presets();
                                    presets.len() != defaults.len()
                                        || presets
                                            .iter()
                                            .zip(defaults.iter())
                                            .any(|(a, b)| {
                                                !desktop_executable_matches(
                                                    &a.executable,
                                                    &b.executable,
                                                ) || a.label != b.label
                                                    || a.kind != b.kind
                                            })
                                }
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.reset_desktop_quick_sources(cx);
                                    });
                                }
                            },
                        )
                        .id("audio-desktop-quick-sources")
                        .keywords([title.to_string(), desc.to_string()])
                    }),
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
                        let default_mode = defaults.ai_noise_suppression;
                        SettingItem::render({
                            let store = store.clone();
                            let title = title.clone();
                            let desc = desc.clone();
                            let ai_ns_options = ai_ns_options.clone();
                            move |options, _, cx| {
                                let current: SharedString = store
                                    .read(cx)
                                    .local_audio()
                                    .ai_noise_suppression
                                    .as_str()
                                    .into();
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    setting_dropdown_button(
                                        "audio-ai-ns-btn",
                                        title.clone(),
                                        ai_ns_options.clone(),
                                        current,
                                        options.size(),
                                        move |val, cx| {
                                            let mode = LocalAiNoiseSuppressionMode::from_str_key(
                                                val.as_ref(),
                                            );
                                            with_store(&store, cx, |s, cx| {
                                                s.update_local_audio(
                                                    |a| a.set_ai_noise_suppression(mode),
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
                                    store.read(cx).local_audio().ai_noise_suppression
                                        != default_mode
                                }
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.update_local_audio(
                                            |a| a.set_ai_noise_suppression(default_mode),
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
                            "GTCRN".to_string(),
                            "DeepFilterNet".to_string(),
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
                            SettingField::dropdown(
                                ns_options,
                                {
                                    let store = store.clone();
                                    move |cx| {
                                        SharedString::from(
                                            store.read(cx).local_audio().noise_suppression.as_str(),
                                        )
                                    }
                                },
                                {
                                    let store = store.clone();
                                    move |val, cx| {
                                        let level =
                                            LocalNoiseSuppressionLevel::from_str_key(val.as_ref());
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(
                                                |a| a.set_noise_suppression(level),
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )
                            .default_value(defaults.noise_suppression.as_str()),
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
}
