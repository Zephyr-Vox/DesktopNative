//! Full-screen client-local App Settings overlay built on `gpui-kit`'s native `Settings` component.

use crate::app::{ActiveOverlay, AppSettingsTab, AppStore, PendingOp, with_store};
use crate::i18n::AppLocale;
use crate::logging;
use crate::ui::components::{
    HoverButtonKind, ai_noise_suppression_label, audio_device_label, close_hide_action_label,
    desktop_quick_source_label, desktop_source_icon, hotkey_setting_field, hover_labeled_button,
    inline_notice, noise_suppression_label, setting_dropdown_button, status_dot, user_avatar,
};
use crate::ui::dialogs::open_confirm_dialog;
use crate::ui::tokens::{
    chrome_surface_bg, floating_capsule_bg, header_bar, scaled_settings_sidebar, section_heading,
    setting_item_row, sidebar_surface_bg, stage_header_bg, tabular_numerals, ui_px, ui_rem,
    workspace_card_bg,
};
use client_core::model::{
    AppUpdateState, CloseWindowBehavior, CloudSyncPhase, DEFAULT_BACKGROUND_BLUR_PX,
    DEFAULT_BACKGROUND_OPACITY, DEFAULT_HIDE_STARTUP_CONSOLE, DEFAULT_ZEPHYRPASS_ISSUER,
    DesktopQuickSource, LocalAiNoiseSuppressionMode, LocalAudioSettings, LocalInputMode,
    LocalNoiseSuppressionLevel, LogLevelPreference, MAX_AUDIO_VOLUME_PERCENT,
    MAX_BACKGROUND_BLUR_PX, MAX_BACKGROUND_OPACITY, MIN_BACKGROUND_OPACITY,
    PRE_RECORD_SECS_OPTIONS, RECORDING_BITRATE_OPTIONS_KBPS, RECORDING_DURATION_OPTIONS_SECS,
    RECORDING_STORAGE_OPTIONS_MB, RecordingSettings, UiScalePreference, UpdateSourcePreference,
    VAD_METER_MAX_DBFS, VAD_METER_MIN_DBFS, desktop_executable_matches,
    normalize_vad_threshold_dbfs, resolve_quick_source_window,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size, StyledExt as _, ThemeMode,
    checkbox::Checkbox,
    group_box::GroupBoxVariant,
    h_flex,
    setting::{
        SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, SettingSection,
        Settings, SettingsState,
    },
    slider::{Slider, SliderEvent, SliderState},
    spinner::Spinner,
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Axis, Context, Entity, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Render, RenderImage, SharedString, Styled as _, StyledImage as _,
    Subscription, Window, div, img, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;
use std::sync::Arc;

/// Full-screen overlay view for client-local audio, appearance, language, and shortcut preferences.
pub struct AppSettingsView {
    store: Entity<AppStore>,
    settings_state: Entity<SettingsState>,
    input_vol_slider: Entity<SliderState>,
    output_vol_slider: Entity<SliderState>,
    vad_slider: Entity<SliderState>,
    bg_opacity_slider: Entity<SliderState>,
    bg_blur_slider: Entity<SliderState>,
    last_synced_tab: Option<AppSettingsTab>,
    last_observed_page_ix: usize,
    _subscriptions: Vec<Subscription>,
}

impl AppSettingsView {
    /// Creates a new [`AppSettingsView`] backed by `gpui-kit`'s [`Settings`].
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let local_audio = store.read(cx).local_audio().clone();
        let initial_bg = store.read(cx).background_settings().clone();
        let settings_state = cx.new(|cx| SettingsState::new(window, cx));
        let input_vol_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(MAX_AUDIO_VOLUME_PERCENT)
                .step(1.0)
                .default_value(local_audio.input_volume)
        });
        let output_vol_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(MAX_AUDIO_VOLUME_PERCENT)
                .step(1.0)
                .default_value(local_audio.output_volume)
        });
        let vad_slider = cx.new(|_| {
            SliderState::new()
                .min(VAD_METER_MIN_DBFS)
                .max(VAD_METER_MAX_DBFS)
                .step(1.0)
                .default_value(normalize_vad_threshold_dbfs(local_audio.vad_threshold))
        });
        let bg_opacity_slider = cx.new(|_| {
            SliderState::new()
                .min((MIN_BACKGROUND_OPACITY * 100.0).round())
                .max((MAX_BACKGROUND_OPACITY * 100.0).round())
                .step(1.0)
                .default_value((initial_bg.opacity * 100.0).round())
        });
        let bg_blur_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(MAX_BACKGROUND_BLUR_PX)
                .step(1.0)
                .default_value(initial_bg.blur_px.round())
        });
        let input_vol_sub = cx.subscribe(&input_vol_slider, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let volume = val.end();
                    with_store(&store, cx, |s, cx| {
                        s.update_local_audio(|audio| audio.input_volume = volume, cx);
                    });
                }
            }
        });
        let output_vol_sub = cx.subscribe(&output_vol_slider, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let volume = val.end();
                    with_store(&store, cx, |s, cx| {
                        s.update_local_audio(|audio| audio.output_volume = volume, cx);
                    });
                }
            }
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
        let bg_opacity_sub = cx.subscribe(&bg_opacity_slider, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let opacity =
                        (val.end() / 100.0).clamp(MIN_BACKGROUND_OPACITY, MAX_BACKGROUND_OPACITY);
                    with_store(&store, cx, |s, cx| {
                        s.set_background_opacity(opacity, cx);
                    });
                }
            }
        });
        let bg_blur_sub = cx.subscribe(&bg_blur_slider, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let blur_px = val.end();
                    with_store(&store, cx, |s, cx| {
                        s.set_background_blur(blur_px, cx);
                    });
                }
            }
        });
        let settings_sub = cx.observe(&settings_state, |this, state, cx| {
            let page_ix = state.read(cx).selected_index().page_ix;
            if page_ix != this.last_observed_page_ix {
                this.last_observed_page_ix = page_ix;
                match AppSettingsTab::from_page_index(page_ix) {
                    Some(AppSettingsTab::Audio) => {
                        this.store
                            .read(cx)
                            .runtime_handle()
                            .refresh_running_audio_windows();
                    }
                    Some(AppSettingsTab::Recording) => {
                        with_store(&this.store, cx, |s, cx| s.refresh_recording_stats(cx));
                    }
                    Some(AppSettingsTab::Developer) => {
                        with_store(&this.store, cx, |s, cx| s.refresh_log_stats(cx));
                    }
                    _ => {}
                }
            }
            cx.notify();
        });
        let telemetry = store.read(cx).telemetry().clone();
        let telemetry_sub = cx.observe(&telemetry, |this, _, cx| {
            if matches!(
                this.store.read(cx).active_overlay(),
                ActiveOverlay::AppSettings(AppSettingsTab::Audio)
            ) {
                cx.notify();
            }
        });
        let store_sub = cx.observe(&store, |this, store, cx| {
            if !matches!(
                store.read(cx).active_overlay(),
                ActiveOverlay::AppSettings(_)
            ) {
                this.last_synced_tab = None;
            }
            cx.notify();
        });

        Self {
            store,
            settings_state,
            input_vol_slider,
            output_vol_slider,
            vad_slider,
            bg_opacity_slider,
            bg_blur_slider,
            last_synced_tab: None,
            last_observed_page_ix: 0,
            _subscriptions: vec![
                input_vol_sub,
                output_vol_sub,
                vad_sub,
                bg_opacity_sub,
                bg_blur_sub,
                settings_sub,
                telemetry_sub,
                store_sub,
            ],
        }
    }

    // Synchronizes externally requested overlay tab selection with `SettingsState`.
    fn sync_selected_page(&mut self, requested_tab: AppSettingsTab, cx: &mut Context<Self>) {
        if self.last_synced_tab == Some(requested_tab) {
            return;
        }
        self.last_synced_tab = Some(requested_tab);

        let page_ix = requested_tab.page_index();
        self.last_observed_page_ix = page_ix;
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
                            h_flex()
                                .w_64()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .w(ui_rem(204.))
                                        .flex_shrink_0()
                                        .child(Slider::new(&vad_slider).horizontal()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .w(ui_rem(44.))
                                        .text_right()
                                        .text_xs()
                                        .font_features(tabular_numerals())
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("{} dB", val.round() as i32)),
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
                                    h_flex()
                                        .w_64()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div().flex_1().child(Slider::new(&slider).horizontal()),
                                        )
                                        .child(
                                            div()
                                                .w(ui_rem(38.))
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
                                    h_flex()
                                        .w_64()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div().flex_1().child(Slider::new(&slider).horizontal()),
                                        )
                                        .child(
                                            div()
                                                .w(ui_rem(38.))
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
                    move |_, _, cx| {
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
                                Size::Small,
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
                                    HoverButtonKind::Ghost,
                                    IconName::Trash,
                                    t!("app.personal_settings.background_clear"),
                                    Size::Small,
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
                                h_flex()
                                    .w_64()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(ui_rem(204.))
                                            .flex_shrink_0()
                                            .child(Slider::new(&slider).horizontal()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .w(ui_rem(44.))
                                            .text_right()
                                            .text_xs()
                                            .font_features(tabular_numerals())
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!("{pct}%")),
                                    )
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
                                h_flex()
                                    .w_64()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(ui_rem(204.))
                                            .flex_shrink_0()
                                            .child(Slider::new(&slider).horizontal()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .w(ui_rem(44.))
                                            .text_right()
                                            .text_xs()
                                            .font_features(tabular_numerals())
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!("{px_val} px")),
                                    )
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

    // Builds the client-local Voice Recording `SettingPage` with Opus encoding parameters,
    // rolling pre-record settings, save directory picker, and bounded folder disk quota controls.
    fn build_recording_page(&self) -> SettingPage {
        let store = self.store.clone();
        let defaults = RecordingSettings::default();

        fn format_duration_option(secs: u32) -> SharedString {
            if secs >= 3_600 && secs.is_multiple_of(3_600) {
                let hours = secs / 3_600;
                if hours == 1 {
                    t!("app.personal_settings.rec_duration_hour_one").into()
                } else {
                    t!("app.personal_settings.rec_duration_hours", hours = hours)
                        .to_string()
                        .into()
                }
            } else if secs >= 60 && secs.is_multiple_of(60) {
                let mins = secs / 60;
                if mins == 1 {
                    t!("app.personal_settings.rec_duration_min_one").into()
                } else {
                    t!("app.personal_settings.rec_duration_mins", mins = mins)
                        .to_string()
                        .into()
                }
            } else {
                t!("app.personal_settings.rec_duration_secs", secs = secs)
                    .to_string()
                    .into()
            }
        }

        fn format_bitrate_option(kbps: u16) -> SharedString {
            let mb_per_hour = (f64::from(kbps) * 3600.0 / 8.0 / 1024.0).round() as u32;
            format!("{kbps} kbps (~{mb_per_hour} MB/h)").into()
        }

        fn format_storage_option(mb: u64) -> SharedString {
            if mb >= 1_024 && mb.is_multiple_of(1_024) {
                format!("{} GB", mb / 1_024).into()
            } else {
                format!("{mb} MB").into()
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn recording_switch_item(
            store: &Entity<AppStore>,
            item_id: &'static str,
            switch_id: &'static str,
            title: SharedString,
            desc: SharedString,
            default_val: bool,
            get: fn(&RecordingSettings) -> bool,
            set: fn(&mut RecordingSettings, bool),
        ) -> SettingItem {
            SettingItem::render({
                let store = store.clone();
                let title = title.clone();
                let desc = desc.clone();
                move |_, _, cx| {
                    let checked = get(store.read(cx).recording_settings());
                    let store = store.clone();
                    setting_item_row(
                        title.clone(),
                        Some(desc.clone()),
                        false,
                        Switch::new(switch_id)
                            .checked(checked)
                            .on_change(move |val, _, cx| {
                                let val = *val;
                                with_store(&store, cx, |s, cx| {
                                    s.update_recording_settings(|r| set(r, val), cx);
                                });
                            }),
                        cx,
                    )
                }
            })
            .on_reset(
                {
                    let store = store.clone();
                    move |cx| get(store.read(cx).recording_settings()) != default_val
                },
                {
                    let store = store.clone();
                    move |_, cx| {
                        with_store(&store, cx, |s, cx| {
                            s.update_recording_settings(|r| set(r, default_val), cx);
                        });
                    }
                },
            )
            .id(item_id)
            .keywords([title.to_string(), desc.to_string()])
        }

        #[allow(clippy::too_many_arguments)]
        fn recording_dropdown_item<T>(
            store: &Entity<AppStore>,
            item_id: &'static str,
            btn_id: &'static str,
            title: SharedString,
            desc: SharedString,
            extra_keyword: Option<&'static str>,
            presets: &[T],
            default_val: T,
            format_label: fn(T) -> SharedString,
            get: fn(&RecordingSettings) -> T,
            set: fn(&mut RecordingSettings, T),
        ) -> SettingItem
        where
            T: Copy + Eq + std::fmt::Display + std::str::FromStr + 'static,
        {
            let preset_options: Vec<(SharedString, SharedString)> = presets
                .iter()
                .map(|&v| (SharedString::from(v.to_string()), format_label(v)))
                .collect();
            let mut keywords = vec![title.to_string(), desc.to_string()];
            if let Some(extra) = extra_keyword {
                keywords.push(extra.to_owned());
            }
            SettingItem::render({
                let store = store.clone();
                let title = title.clone();
                let desc = desc.clone();
                move |options, _, cx| {
                    let current_val = get(store.read(cx).recording_settings());
                    let current: SharedString = current_val.to_string().into();
                    let mut opts = preset_options.clone();
                    if !opts.iter().any(|(val, _)| val == &current) {
                        opts.insert(0, (current.clone(), format_label(current_val)));
                    }
                    let store = store.clone();
                    setting_item_row(
                        title.clone(),
                        Some(desc.clone()),
                        false,
                        setting_dropdown_button(
                            btn_id,
                            title.clone(),
                            opts,
                            current,
                            options.size(),
                            move |val, cx| {
                                if let Ok(parsed) = val.parse::<T>() {
                                    with_store(&store, cx, |s, cx| {
                                        s.update_recording_settings(|r| set(r, parsed), cx);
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
                    move |cx| get(store.read(cx).recording_settings()) != default_val
                },
                {
                    let store = store.clone();
                    move |_, cx| {
                        with_store(&store, cx, |s, cx| {
                            s.update_recording_settings(|r| set(r, default_val), cx);
                        });
                    }
                },
            )
            .id(item_id)
            .keywords(keywords)
        }

        SettingPage::new(t!("app.personal_settings.tab_recording").to_string())
            .icon(IconName::CircleDot)
            .default_open(true)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_recording_params").to_string())
                    .item(recording_switch_item(
                        &store,
                        "rec-pre-record-enabled",
                        "rec-pre-record-sw",
                        t!("app.personal_settings.rec_pre_record_label").into(),
                        t!("app.personal_settings.rec_pre_record_desc").into(),
                        defaults.pre_record_enabled,
                        |r| r.pre_record_enabled,
                        |r, v| r.pre_record_enabled = v,
                    ))
                    .item(recording_dropdown_item(
                        &store,
                        "rec-pre-record-secs",
                        "rec-pre-record-secs-btn",
                        t!("app.personal_settings.rec_pre_record_secs_label").into(),
                        t!("app.personal_settings.rec_pre_record_secs_desc").into(),
                        None,
                        &PRE_RECORD_SECS_OPTIONS,
                        defaults.pre_record_secs,
                        format_duration_option,
                        |r| r.pre_record_secs,
                        |r, v| r.pre_record_secs = v,
                    ))
                    .item(recording_dropdown_item(
                        &store,
                        "rec-bitrate",
                        "rec-bitrate-btn",
                        t!("app.personal_settings.rec_bitrate_label").into(),
                        t!("app.personal_settings.rec_bitrate_desc").into(),
                        Some("Opus"),
                        &RECORDING_BITRATE_OPTIONS_KBPS,
                        defaults.bitrate_kbps,
                        format_bitrate_option,
                        |r| r.bitrate_kbps,
                        |r, v| r.bitrate_kbps = v,
                    ))
                    .item(recording_dropdown_item(
                        &store,
                        "rec-max-duration",
                        "rec-max-duration-btn",
                        t!("app.personal_settings.rec_max_duration_label").into(),
                        t!("app.personal_settings.rec_max_duration_desc").into(),
                        None,
                        &RECORDING_DURATION_OPTIONS_SECS,
                        defaults.max_duration_secs,
                        format_duration_option,
                        |r| r.max_duration_secs,
                        |r, v| r.max_duration_secs = v,
                    ))
                    .item(recording_switch_item(
                        &store,
                        "rec-include-desktop",
                        "rec-include-desktop-sw",
                        t!("app.personal_settings.rec_include_desktop_label").into(),
                        t!("app.personal_settings.rec_include_desktop_desc").into(),
                        defaults.include_desktop_audio,
                        |r| r.include_desktop_audio,
                        |r, v| r.include_desktop_audio = v,
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_recording_storage").to_string())
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.rec_save_dir_label").into();
                        let choose_label: SharedString =
                            t!("app.personal_settings.rec_choose_folder").into();
                        let open_label: SharedString =
                            t!("app.personal_settings.rec_open_folder").into();
                        SettingItem::render({
                            let store = store.clone();
                            let title = title.clone();
                            let choose_label = choose_label.clone();
                            let open_label = open_label.clone();
                            move |options, _, cx| {
                                let effective_path: SharedString = store
                                    .read(cx)
                                    .effective_recordings_dir()
                                    .to_owned()
                                    .into();
                                let pick_store = store.clone();
                                let open_store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(effective_path),
                                    true,
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_2()
                                        .child(hover_labeled_button(
                                            "rec-choose-folder",
                                            HoverButtonKind::Outline,
                                            IconName::FolderOpen,
                                            choose_label.clone(),
                                            options.size(),
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    with_store(&pick_store, cx, |s, cx| {
                                                        s.pick_recordings_folder(window, cx);
                                                    });
                                                })
                                            },
                                        ))
                                        .child(hover_labeled_button(
                                            "rec-open-folder",
                                            HoverButtonKind::Outline,
                                            IconName::Folder,
                                            open_label.clone(),
                                            options.size(),
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    with_store(&open_store, cx, |s, cx| {
                                                        s.open_recordings_folder(window, cx);
                                                    });
                                                })
                                            },
                                        )),
                                    cx,
                                )
                            }
                        })
                        .on_reset(
                            {
                                let store = store.clone();
                                move |cx| store.read(cx).recording_settings().save_dir.is_some()
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| s.reset_recordings_folder(cx));
                                }
                            },
                        )
                        .id("rec-save-dir")
                        .keywords([title.to_string(), choose_label.to_string()])
                    })
                    .item(recording_dropdown_item(
                        &store,
                        "rec-max-storage",
                        "rec-max-storage-btn",
                        t!("app.personal_settings.rec_max_storage_label").into(),
                        t!("app.personal_settings.rec_max_storage_desc").into(),
                        None,
                        &RECORDING_STORAGE_OPTIONS_MB,
                        defaults.max_storage_mb,
                        format_storage_option,
                        |r| r.max_storage_mb,
                        |r, v| r.max_storage_mb = v,
                    ))
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.rec_files_label").into();
                        let clear_label: SharedString =
                            t!("app.personal_settings.rec_clear_btn").into();
                        SettingItem::render({
                            let store = store.clone();
                            let title = title.clone();
                            let clear_label = clear_label.clone();
                            move |options, _, cx| {
                                let (stats, clearing) = {
                                    let s = store.read(cx);
                                    (
                                        s.recording_storage_stats(),
                                        s.is_pending(&PendingOp::ClearRecordings),
                                    )
                                };
                                let summary: SharedString = if stats.file_count == 0 {
                                    t!("app.personal_settings.rec_files_empty").into()
                                } else if stats.file_count == 1 {
                                    t!(
                                        "app.personal_settings.rec_files_summary_one",
                                        size = logging::format_bytes(stats.total_bytes)
                                    )
                                    .to_string()
                                    .into()
                                } else {
                                    t!(
                                        "app.personal_settings.rec_files_summary",
                                        count = stats.file_count,
                                        size = logging::format_bytes(stats.total_bytes)
                                    )
                                    .to_string()
                                    .into()
                                };
                                let no_files = stats.file_count == 0 && stats.total_bytes == 0;
                                let clear_store = store.clone();
                                let clear_summary = summary.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(summary),
                                    false,
                                    hover_labeled_button(
                                        "rec-clear-files",
                                        HoverButtonKind::DangerOutline,
                                        IconName::Trash,
                                        clear_label.clone(),
                                        options.size(),
                                        clearing,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                let confirm_store = clear_store.clone();
                                                open_confirm_dialog(
                                                    clear_store.clone(),
                                                    PendingOp::ClearRecordings,
                                                    "clear-recordings",
                                                    t!(
                                                        "app.personal_settings.rec_clear_confirm_title"
                                                    ),
                                                    Some(clear_summary.clone()),
                                                    t!(
                                                        "app.personal_settings.rec_clear_confirm_desc"
                                                    ),
                                                    t!(
                                                        "app.personal_settings.rec_clear_confirm_action"
                                                    ),
                                                    move |window, cx| {
                                                        with_store(&confirm_store, cx, |s, cx| {
                                                            s.clear_recordings(window, cx);
                                                        });
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            })
                                        },
                                    )
                                    .disabled(no_files),
                                    cx,
                                )
                            }
                        })
                        .id("rec-files-manage")
                        .keywords([title.to_string(), clear_label.to_string()])
                    }),
            )
    }

    // Builds the client-local Developer & Debug `SettingPage` with log level, export, and cleanup.
    fn build_developer_page(&self) -> SettingPage {
        let store = self.store.clone();
        SettingPage::new(t!("app.personal_settings.tab_developer").to_string())
            .icon(IconName::Bug)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_diagnostics").to_string())
                .item({
                    let title: SharedString = t!("app.personal_settings.debug_log_label").into();
                    let base_desc: SharedString = t!("app.personal_settings.debug_log_desc").into();
                    let env_override_note: SharedString =
                        t!("app.personal_settings.debug_log_env_override").into();
                    SettingItem::render({
                        let store = store.clone();
                        let title = title.clone();
                        let base_desc = base_desc.clone();
                        let env_override_note = env_override_note.clone();
                        move |_, _, cx| {
                            let checked = store.read(cx).log_level().is_debug();
                            let desc: SharedString = if logging::is_env_override_active() {
                                format!("{base_desc}\n{env_override_note}").into()
                            } else {
                                base_desc.clone()
                            };
                            let store = store.clone();
                            setting_item_row(
                                title.clone(),
                                Some(desc),
                                false,
                                Switch::new("diagnostics-debug-log-sw")
                                    .checked(checked)
                                    .on_change(move |val, _, cx| {
                                        let level = if *val {
                                            LogLevelPreference::Debug
                                        } else {
                                            LogLevelPreference::Info
                                        };
                                        with_store(&store, cx, |s, cx| {
                                            s.set_log_level(level, cx);
                                        });
                                    }),
                                cx,
                            )
                        }
                    })
                    .on_reset(
                        {
                            let store = store.clone();
                            move |cx| store.read(cx).log_level() != LogLevelPreference::Info
                        },
                        {
                            let store = store.clone();
                            move |_, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_log_level(LogLevelPreference::Info, cx);
                                });
                            }
                        },
                    )
                    .id("diagnostics-debug-log")
                    .keywords([
                        title.to_string(),
                        base_desc.to_string(),
                        "log".to_string(),
                        "debug".to_string(),
                    ])
                })
                .item({
                    let title: SharedString =
                        t!("app.personal_settings.hide_startup_console_label").into();
                    let desc: SharedString =
                        t!("app.personal_settings.hide_startup_console_desc").into();
                    SettingItem::render({
                        let store = store.clone();
                        let title = title.clone();
                        let desc = desc.clone();
                        move |_, _, cx| {
                            let checked = store.read(cx).hide_startup_console();
                            let store = store.clone();
                            setting_item_row(
                                title.clone(),
                                Some(desc.clone()),
                                false,
                                Switch::new("diagnostics-hide-startup-console-sw")
                                    .checked(checked)
                                    .on_change(move |val, _, cx| {
                                        let val = *val;
                                        with_store(&store, cx, |s, cx| {
                                            s.set_hide_startup_console(val, cx);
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
                                store.read(cx).hide_startup_console()
                                    != DEFAULT_HIDE_STARTUP_CONSOLE
                            }
                        },
                        {
                            let store = store.clone();
                            move |_, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.set_hide_startup_console(DEFAULT_HIDE_STARTUP_CONSOLE, cx);
                                });
                            }
                        },
                    )
                    .id("diagnostics-hide-startup-console")
                    .keywords([
                        title.to_string(),
                        desc.to_string(),
                        "console".to_string(),
                        "terminal".to_string(),
                    ])
                })
                .item({
                    let title: SharedString = t!("app.personal_settings.log_files_label").into();
                    let open_label: SharedString = t!("app.personal_settings.open_logs_dir").into();
                    let export_label: SharedString = t!("app.personal_settings.export_logs").into();
                    let clear_label: SharedString = t!("app.personal_settings.clear_logs").into();
                    SettingItem::render({
                        let title = title.clone();
                        let open_label = open_label.clone();
                        let export_label = export_label.clone();
                        let clear_label = clear_label.clone();
                        move |options, _, cx| {
                            let (stats, exporting, clearing) = {
                                let s = store.read(cx);
                                (
                                    s.log_storage_stats(),
                                    s.is_pending(&PendingOp::ExportLogs),
                                    s.is_pending(&PendingOp::ClearLogs),
                                )
                            };
                            let summary: SharedString = if stats.file_count == 0 {
                                t!("app.personal_settings.log_files_empty").into()
                            } else {
                                t!(
                                    "app.personal_settings.log_files_summary",
                                    count = stats.file_count,
                                    size = logging::format_bytes(stats.total_bytes)
                                )
                                .to_string()
                                .into()
                            };
                            let no_logs = stats.file_count == 0 && stats.total_bytes == 0;
                            let open_store = store.clone();
                            let export_store = store.clone();
                            let clear_store = store.clone();
                            let clear_summary = summary.clone();
                            setting_item_row(
                                title.clone(),
                                Some(summary),
                                false,
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_wrap()
                                    .child(hover_labeled_button(
                                        "diagnostics-open-logs",
                                        HoverButtonKind::Outline,
                                        IconName::Folder,
                                        open_label.clone(),
                                        options.size(),
                                        false,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                with_store(&open_store, cx, |s, cx| {
                                                    s.open_logs_folder(window, cx);
                                                });
                                            })
                                        },
                                    ))
                                    .child(
                                        hover_labeled_button(
                                            "diagnostics-export-logs",
                                            HoverButtonKind::Outline,
                                            IconName::Download,
                                            export_label.clone(),
                                            options.size(),
                                            exporting,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    with_store(&export_store, cx, |s, cx| {
                                                        s.export_logs_archive(window, cx);
                                                    });
                                                })
                                            },
                                        )
                                        .disabled(clearing),
                                    )
                                    .child(
                                        hover_labeled_button(
                                            "diagnostics-clear-logs",
                                            HoverButtonKind::DangerOutline,
                                            IconName::Trash,
                                            clear_label.clone(),
                                            options.size(),
                                            clearing,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    let confirm_store = clear_store.clone();
                                                    open_confirm_dialog(
                                                        clear_store.clone(),
                                                        PendingOp::ClearLogs,
                                                        "clear-logs",
                                                        t!(
                                                            "app.personal_settings.clear_logs_confirm_title"
                                                        ),
                                                        Some(clear_summary.clone()),
                                                        t!(
                                                            "app.personal_settings.clear_logs_confirm_desc"
                                                        ),
                                                        t!(
                                                            "app.personal_settings.clear_logs_confirm_action"
                                                        ),
                                                        move |window, cx| {
                                                            with_store(
                                                                &confirm_store,
                                                                cx,
                                                                |s, cx| {
                                                                    s.clear_diagnostic_logs(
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
                                        )
                                        .disabled(exporting || no_logs),
                                    ),
                                cx,
                            )
                        }
                    })
                    .id("diagnostics-log-files")
                    .keywords([
                        title.to_string(),
                        open_label.to_string(),
                        export_label.to_string(),
                        clear_label.to_string(),
                        "zip".to_string(),
                        "logs".to_string(),
                    ])
                }),
        )
    }

    // Builds the client-local About & Updates `SettingPage` with version info, source mirror,
    // background download progress, and manual restart-to-apply controls.
    fn build_about_page(&self) -> SettingPage {
        let store = self.store.clone();
        let source_options = vec![
            (
                SharedString::from(UpdateSourcePreference::GithubDirect.as_str()),
                SharedString::from(t!("app.personal_settings.update_source_github").to_string()),
            ),
            (
                SharedString::from(UpdateSourcePreference::GhProxyMirror.as_str()),
                SharedString::from(t!("app.personal_settings.update_source_gh_proxy").to_string()),
            ),
        ];

        SettingPage::new(t!("app.personal_settings.tab_about").to_string())
            .icon(IconName::Download)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_updates").to_string())
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.app_version_label").into();
                        let version_text: SharedString =
                            format!("v{}", env!("CARGO_PKG_VERSION")).into();
                        SettingItem::render({
                            let title = title.clone();
                            let version_text = version_text.clone();
                            move |_, _, cx| {
                                setting_item_row(
                                    title.clone(),
                                    None,
                                    false,
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .font_features(tabular_numerals())
                                        .child(version_text.clone()),
                                    cx,
                                )
                            }
                        })
                        .id("about-app-version")
                        .keywords([title.to_string(), version_text.to_string(), "version".into()])
                    })
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.update_source_label").into();
                        let desc: SharedString =
                            t!("app.personal_settings.update_source_desc").into();
                        let default_source = UpdateSourcePreference::GithubDirect;
                        SettingItem::render({
                            let store = store.clone();
                            let source_options = source_options.clone();
                            let title = title.clone();
                            let desc = desc.clone();
                            move |options, _, cx| {
                                let current: SharedString =
                                    store.read(cx).update_source().as_str().into();
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    Some(desc.clone()),
                                    false,
                                    setting_dropdown_button(
                                        "about-update-source-btn",
                                        title.clone(),
                                        source_options.clone(),
                                        current,
                                        options.size(),
                                        move |val, cx| {
                                            let pref =
                                                UpdateSourcePreference::from_str_key(val.as_ref());
                                            with_store(&store, cx, |s, cx| {
                                                s.set_update_source(pref, cx);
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
                                move |cx| store.read(cx).update_source() != default_source
                            },
                            {
                                let store = store.clone();
                                move |_, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.set_update_source(default_source, cx);
                                    });
                                }
                            },
                        )
                        .id("about-update-source")
                        .keywords([title.to_string(), desc.to_string()])
                    })
                    .item({
                        let title: SharedString =
                            t!("app.personal_settings.update_status_label").into();
                        let check_label: SharedString =
                            t!("app.personal_settings.update_check_btn").into();
                        let restart_label: SharedString =
                            t!("app.personal_settings.update_restart_btn").into();
                        SettingItem::render({
                            let title = title.clone();
                            let check_label = check_label.clone();
                            let restart_label = restart_label.clone();
                            move |options, _, cx| {
                                let (update_state, applying, in_voice) = {
                                    let s = store.read(cx);
                                    (
                                        s.update_state().clone(),
                                        s.is_pending(&PendingOp::ApplyUpdate),
                                        s.is_in_voice_channel(),
                                    )
                                };
                                let supported = update_state.is_supported();
                                let busy = update_state.is_busy();
                                let download_progress = match &update_state {
                                    AppUpdateState::Downloading { progress, .. } => {
                                        Some(f32::from(*progress) / 100.0)
                                    }
                                    _ => None,
                                };
                                let ready_version =
                                    update_state.ready_version().map(str::to_owned);
                                let status_desc: SharedString = match &update_state {
                                    AppUpdateState::Unsupported => {
                                        t!("app.personal_settings.update_unsupported_desc").into()
                                    }
                                    AppUpdateState::Idle => {
                                        t!("app.personal_settings.update_idle_desc").into()
                                    }
                                    AppUpdateState::Checking => {
                                        t!("app.personal_settings.update_checking").into()
                                    }
                                    AppUpdateState::UpToDate => {
                                        t!("app.personal_settings.update_up_to_date").into()
                                    }
                                    AppUpdateState::Downloading { version, progress } => t!(
                                        "app.personal_settings.update_downloading",
                                        version = version,
                                        progress = progress
                                    )
                                    .to_string()
                                    .into(),
                                    AppUpdateState::ReadyToInstall { version, .. } => t!(
                                        "app.personal_settings.update_ready_desc",
                                        version = version
                                    )
                                    .to_string()
                                    .into(),
                                    AppUpdateState::Failed { message } => t!(
                                        "app.personal_settings.update_failed",
                                        error = message
                                    )
                                    .to_string()
                                    .into(),
                                };

                                let check_store = store.clone();
                                let restart_store = store.clone();
                                v_flex()
                                    .w_full()
                                    .gap_2()
                                    .child(setting_item_row(
                                        title.clone(),
                                        Some(status_desc),
                                        false,
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .flex_wrap()
                                            .when_some(ready_version, |row, version| {
                                                let restart_store = restart_store.clone();
                                                let restart_label = restart_label.clone();
                                                row.child(
                                                    hover_labeled_button(
                                                        "about-update-restart",
                                                        HoverButtonKind::Primary,
                                                        IconName::Download,
                                                        restart_label,
                                                        options.size(),
                                                        applying,
                                                        move |btn| {
                                                            btn.on_click(move |_, window, cx| {
                                                                if in_voice {
                                                                    let confirm_store =
                                                                        restart_store.clone();
                                                                    let version_badge: SharedString =
                                                                        format!("v{version}")
                                                                            .into();
                                                                    open_confirm_dialog(
                                                                        restart_store.clone(),
                                                                        PendingOp::ApplyUpdate,
                                                                        "apply-update-restart",
                                                                        t!(
                                                                            "app.personal_settings.update_restart_voice_confirm_title"
                                                                        ),
                                                                        Some(version_badge),
                                                                        t!(
                                                                            "app.personal_settings.update_restart_voice_confirm_desc"
                                                                        ),
                                                                        t!(
                                                                            "app.personal_settings.update_restart_btn"
                                                                        ),
                                                                        move |window, cx| {
                                                                            with_store(
                                                                                &confirm_store,
                                                                                cx,
                                                                                |s, cx| {
                                                                                    s.apply_pending_update_and_restart(window, cx);
                                                                                },
                                                                            );
                                                                        },
                                                                        window,
                                                                        cx,
                                                                    );
                                                                } else {
                                                                    with_store(
                                                                        &restart_store,
                                                                        cx,
                                                                        |s, cx| {
                                                                            s.apply_pending_update_and_restart(window, cx);
                                                                        },
                                                                    );
                                                                }
                                                            })
                                                        },
                                                    )
                                                    .disabled(applying),
                                                )
                                            })
                                            .child(
                                                hover_labeled_button(
                                                    "about-update-check",
                                                    HoverButtonKind::Outline,
                                                    IconName::RefreshCw,
                                                    check_label.clone(),
                                                    options.size(),
                                                    busy,
                                                    move |btn| {
                                                        btn.on_click(move |_, _, cx| {
                                                            check_store
                                                                .read(cx)
                                                                .check_for_updates();
                                                        })
                                                    },
                                                )
                                                .disabled(!supported || busy || applying),
                                            ),
                                        cx,
                                    ))
                                    .when_some(download_progress, |col, ratio| {
                                        col.child(
                                            div()
                                                .w_full()
                                                .h(ui_rem(4.))
                                                .rounded_full()
                                                .overflow_hidden()
                                                .bg(cx.theme().secondary)
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(gpui_kit::relative(
                                                            ratio.clamp(0.0, 1.0),
                                                        ))
                                                        .rounded_full()
                                                        .bg(cx.theme().primary),
                                                ),
                                        )
                                    })
                            }
                        })
                        .id("about-update-status")
                        .keywords([
                            title.to_string(),
                            check_label.to_string(),
                            restart_label.to_string(),
                            "update".to_string(),
                            "upgrade".to_string(),
                        ])
                    }),
            )
    }
    // Builds the global ZephyrPass account & cross-device cloud-sync `SettingPage`.
    fn build_zephyrpass_page(&self) -> SettingPage {
        let store = self.store.clone();
        SettingPage::new(t!("app.onboarding.zephyrpass_brand").to_string())
            .icon(IconName::CircleUser)
            .default_open(true)
            .resettable(false)
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_zephyrpass_account").to_string())
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            move |options, _, cx| {
                                let state = store.read(cx);
                                let size = options.size();
                                if let Some(issuer) =
                                    state.pending_zephyrpass_login_issuer().map(str::to_owned)
                                {
                                    let store_cancel = store.clone();
                                    return h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    Spinner::new().small().color(cx.theme().primary),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .text_sm()
                                                        .child(t!(
                                                            "app.onboarding.zephyrpass_waiting_browser"
                                                        )),
                                                ),
                                        )
                                        .child(hover_labeled_button(
                                            "app-zp-cancel-login",
                                            HoverButtonKind::Outline,
                                            IconName::X,
                                            t!("app.common.cancel"),
                                            size,
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, _, cx| {
                                                    let iss = issuer.clone();
                                                    with_store(&store_cancel, cx, |s, cx| {
                                                        s.cancel_zephyrpass_login(&iss, cx);
                                                    });
                                                })
                                            },
                                        ))
                                        .into_any_element();
                                }

                                let Some(sess) = state.primary_zephyrpass_session().cloned() else {
                                    let store_login = store.clone();
                                    return setting_item_row(
                                        t!("app.onboarding.zephyrpass_brand"),
                                        Some(t!("app.rail.zephyrpass_not_signed_in").into()),
                                        false,
                                        hover_labeled_button(
                                            "app-zp-sign-in",
                                            HoverButtonKind::Primary,
                                            IconName::KeyRound,
                                            t!("app.onboarding.sign_in_with_zephyrpass"),
                                            size,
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
                                        ),
                                        cx,
                                    )
                                    .into_any_element();
                                };

                                let avatar_image = state
                                    .zephyrpass_avatar_source(sess.profile.avatar_url.as_deref());
                                let issuer_key =
                                    sess.issuer.trim().trim_end_matches('/').to_owned();
                                let logging_out =
                                    state.is_pending(&PendingOp::ZephyrPassLogout(issuer_key));
                                let missing_services = !sess.has_services_scope;
                                let issuer_manage = sess.issuer.clone();
                                let issuer_logout = sess.issuer.clone();
                                let issuer_reauth = sess.issuer.clone();
                                let store_manage = store.clone();
                                let store_logout = store.clone();
                                let store_reauth = store.clone();

                                v_flex()
                                    .w_full()
                                    .gap_3()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_4()
                                            .child(
                                                h_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .items_center()
                                                    .gap_3()
                                                    .child(user_avatar(
                                                        &sess.profile.nickname,
                                                        avatar_image,
                                                        Size::Size(ui_px(44., cx)),
                                                        cx,
                                                    ))
                                                    .child(
                                                        v_flex()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .gap_0p5()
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
                                                                    .min_w_0()
                                                                    .line_height(ui_rem(16.))
                                                                    .truncate()
                                                                    .text_xs()
                                                                    .text_color(
                                                                        cx.theme().muted_foreground,
                                                                    )
                                                                    .child(format!(
                                                                        "@{}",
                                                                        sess.profile.username
                                                                    )),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(hover_labeled_button(
                                                        "app-zp-manage",
                                                        HoverButtonKind::Outline,
                                                        IconName::Globe,
                                                        t!(
                                                            "app.account_settings.manage_on_zephyrpass"
                                                        ),
                                                        size,
                                                        false,
                                                        move |btn| {
                                                            btn.on_click(move |_, window, cx| {
                                                                let target = issuer_manage.clone();
                                                                with_store(
                                                                    &store_manage,
                                                                    cx,
                                                                    |s, cx| {
                                                                        s.open_external_url(
                                                                            &target, window, cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
                                                        },
                                                    ))
                                                    .child(hover_labeled_button(
                                                        "app-zp-sign-out",
                                                        HoverButtonKind::DangerOutline,
                                                        IconName::LogOut,
                                                        t!(
                                                            "app.account_settings.sign_out_zephyrpass"
                                                        ),
                                                        size,
                                                        logging_out,
                                                        move |btn| {
                                                            btn.on_click(move |_, window, cx| {
                                                                let iss = issuer_logout.clone();
                                                                with_store(
                                                                    &store_logout,
                                                                    cx,
                                                                    |s, cx| {
                                                                        s.logout_zephyrpass(
                                                                            iss, window, cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
                                                        },
                                                    )),
                                            ),
                                    )
                                    .when(missing_services, |col| {
                                        col.child(inline_notice(
                                            IconName::TriangleAlert,
                                            cx.theme().warning,
                                            t!("app.error.zephyrpass_insufficient_scope"),
                                        ))
                                        .child(
                                            h_flex().justify_end().child(hover_labeled_button(
                                                "app-zp-reauth-services",
                                                HoverButtonKind::Primary,
                                                IconName::KeyRound,
                                                t!("app.onboarding.zephyrpass_reauthorize"),
                                                size,
                                                false,
                                                move |btn| {
                                                    btn.on_click(move |_, window, cx| {
                                                        let iss = issuer_reauth.clone();
                                                        with_store(&store_reauth, cx, |s, cx| {
                                                            s.start_zephyrpass_login(
                                                                iss, window, cx,
                                                            );
                                                        });
                                                    })
                                                },
                                            )),
                                        )
                                    })
                                    .into_any_element()
                            }
                        })
                        .id("app-zephyrpass-account")
                        .keywords([
                            "ZephyrPass".to_string(),
                            t!("app.personal_settings.group_zephyrpass_account").to_string(),
                        ]),
                    ),
            )
            .group(
                SettingGroup::new()
                    .title(t!("app.personal_settings.group_cloud_sync").to_string())
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = t!("app.personal_settings.zp_cloud_sync_enabled").to_string();
                            move |_, _, cx| {
                                let state = store.read(cx);
                                let signed_in = state.primary_zephyrpass_session().is_some();
                                let login_busy =
                                    state.pending_zephyrpass_login_issuer().is_some();
                                let checked = state.cloud_sync().enabled;
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    None,
                                    false,
                                    Switch::new("app-zp-cloud-sync-sw")
                                        .checked(checked)
                                        .disabled(!signed_in || login_busy)
                                        .on_change(move |val, window, cx| {
                                            let val = *val;
                                            with_store(&store, cx, |s, cx| {
                                                s.set_cloud_sync_enabled(val, window, cx);
                                            });
                                        }),
                                    cx,
                                )
                            }
                        })
                        .id("app-zp-cloud-sync-enabled")
                        .keywords([
                            "sync".to_string(),
                            "cloud".to_string(),
                            t!("app.personal_settings.zp_cloud_sync_enabled").to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = t!("app.personal_settings.zp_sync_settings").to_string();
                            move |_, _, cx| {
                                let state = store.read(cx);
                                let signed_in = state.primary_zephyrpass_session().is_some();
                                let prefs = state.cloud_sync();
                                let checked = prefs.sync_settings;
                                let disabled = !signed_in || !prefs.enabled;
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    None,
                                    false,
                                    Switch::new("app-zp-sync-settings-sw")
                                        .checked(checked)
                                        .disabled(disabled)
                                        .on_change(move |val, window, cx| {
                                            let val = *val;
                                            with_store(&store, cx, |s, cx| {
                                                s.set_cloud_sync_settings(val, window, cx);
                                            });
                                        }),
                                    cx,
                                )
                            }
                        })
                        .id("app-zp-sync-settings")
                        .keywords([
                            "sync".to_string(),
                            "settings".to_string(),
                            t!("app.personal_settings.zp_sync_settings").to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = t!("app.personal_settings.zp_sync_servers").to_string();
                            move |_, _, cx| {
                                let state = store.read(cx);
                                let signed_in = state.primary_zephyrpass_session().is_some();
                                let prefs = state.cloud_sync();
                                let checked = prefs.sync_servers;
                                let disabled = !signed_in || !prefs.enabled;
                                let store = store.clone();
                                setting_item_row(
                                    title.clone(),
                                    None,
                                    false,
                                    Switch::new("app-zp-sync-servers-sw")
                                        .checked(checked)
                                        .disabled(disabled)
                                        .on_change(move |val, window, cx| {
                                            let val = *val;
                                            with_store(&store, cx, |s, cx| {
                                                s.set_cloud_sync_servers(val, window, cx);
                                            });
                                        }),
                                    cx,
                                )
                            }
                        })
                        .id("app-zp-sync-servers")
                        .keywords([
                            "sync".to_string(),
                            "servers".to_string(),
                            t!("app.personal_settings.zp_sync_servers").to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::render({
                            let store = store.clone();
                            let title = t!("app.personal_settings.zp_sync_status").to_string();
                            move |options, _, cx| {
                                let state = store.read(cx);
                                let size = options.size();
                                let primary = state.primary_zephyrpass_session();
                                let signed_in = primary.is_some();
                                let has_sync_scope = primary.is_some_and(|s| s.has_sync_scope);
                                let prefs = state.cloud_sync();
                                let status = state.cloud_sync_status();
                                let syncing = state.is_pending(&PendingOp::CloudSyncNow)
                                    || status.phase == CloudSyncPhase::Syncing;
                                let clearing = state.is_pending(&PendingOp::ClearCloudSyncData);
                                let login_busy =
                                    state.pending_zephyrpass_login_issuer().is_some();

                                let needs_scope = signed_in
                                    && (status.phase == CloudSyncPhase::ScopeRequired
                                        || (prefs.enabled && !has_sync_scope));

                                let status_desc: SharedString = if !signed_in {
                                    t!("app.rail.zephyrpass_not_signed_in").into()
                                } else if syncing {
                                    t!("app.personal_settings.zp_sync_status_syncing").into()
                                } else if needs_scope {
                                    t!("app.personal_settings.zp_sync_status_scope_required").into()
                                } else {
                                    match &status.phase {
                                        CloudSyncPhase::SchemaTooNew => {
                                            t!("app.error.zephyrpass_sync_schema_too_new").into()
                                        }
                                        CloudSyncPhase::Error(detail) => detail.clone().into(),
                                        CloudSyncPhase::Synced | CloudSyncPhase::Idle => {
                                            if let Some(ms) = status.last_synced_at_ms {
                                                t!(
                                                    "app.personal_settings.zp_sync_last_synced",
                                                    time = format_local_sync_time(ms)
                                                )
                                                .to_string()
                                                .into()
                                            } else {
                                                t!("app.personal_settings.zp_sync_status_never")
                                                    .into()
                                            }
                                        }
                                        CloudSyncPhase::Syncing
                                        | CloudSyncPhase::ScopeRequired => {
                                            t!("app.personal_settings.zp_sync_status_syncing")
                                                .into()
                                        }
                                    }
                                };

                                let control = if needs_scope {
                                    let store = store.clone();
                                    hover_labeled_button(
                                        "app-zp-authorize-sync",
                                        HoverButtonKind::Primary,
                                        IconName::KeyRound,
                                        t!("app.personal_settings.zp_authorize_sync"),
                                        size,
                                        false,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                with_store(&store, cx, |s, cx| {
                                                    s.authorize_zephyrpass_sync(true, window, cx);
                                                });
                                            })
                                        },
                                    )
                                    .disabled(login_busy)
                                } else {
                                    let store = store.clone();
                                    hover_labeled_button(
                                        "app-zp-sync-now",
                                        HoverButtonKind::Outline,
                                        IconName::RefreshCw,
                                        t!("app.personal_settings.zp_sync_now"),
                                        size,
                                        syncing,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                with_store(&store, cx, |s, cx| {
                                                    s.sync_cloud_now(true, window, cx);
                                                });
                                            })
                                        },
                                    )
                                    .disabled(
                                        !signed_in
                                            || !prefs.enabled
                                            || !has_sync_scope
                                            || clearing
                                            || login_busy,
                                    )
                                };

                                setting_item_row(title.clone(), Some(status_desc), false, control, cx)
                            }
                        })
                        .id("app-zp-sync-status")
                        .keywords([
                            "sync".to_string(),
                            t!("app.personal_settings.zp_sync_now").to_string(),
                        ]),
                    )
                    .item(
                        SettingItem::new(
                            t!("app.personal_settings.zp_clear_cloud_data").to_string(),
                            SettingField::render({
                                let store = store.clone();
                                move |options, _, cx| {
                                    let state = store.read(cx);
                                    let primary = state.primary_zephyrpass_session();
                                    let can_clear = primary.is_some_and(|s| s.has_sync_scope);
                                    let syncing = state.is_pending(&PendingOp::CloudSyncNow)
                                        || state.cloud_sync_status().phase
                                            == CloudSyncPhase::Syncing;
                                    let clearing =
                                        state.is_pending(&PendingOp::ClearCloudSyncData);
                                    let store = store.clone();
                                    hover_labeled_button(
                                        "app-zp-clear-cloud",
                                        HoverButtonKind::DangerOutline,
                                        IconName::Trash,
                                        t!("app.personal_settings.zp_clear_cloud_action"),
                                        options.size(),
                                        clearing,
                                        move |btn| {
                                            btn.on_click(move |_, window, cx| {
                                                let store_confirm = store.clone();
                                                open_confirm_dialog(
                                                    store.clone(),
                                                    PendingOp::ClearCloudSyncData,
                                                    "confirm-clear-cloud-sync",
                                                    t!("app.confirm.clear_cloud_sync_title"),
                                                    None,
                                                    t!("app.confirm.clear_cloud_sync_desc"),
                                                    t!("app.personal_settings.zp_clear_cloud_action"),
                                                    move |window, cx| {
                                                        with_store(&store_confirm, cx, |s, cx| {
                                                            s.clear_cloud_sync_data(
                                                                true, window, cx,
                                                            );
                                                        });
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            })
                                        },
                                    )
                                    .disabled(!can_clear || syncing)
                                }
                            }),
                        )
                        .id("app-zp-clear-cloud-data")
                        .keywords([
                            "sync".to_string(),
                            "clear".to_string(),
                            t!("app.personal_settings.zp_clear_cloud_data").to_string(),
                        ]),
                    ),
            )
    }
}

// Formats a Unix millisecond timestamp into a compact local `YYYY-MM-DD HH:MM:SS` string.
fn format_local_sync_time(unix_ms: i64) -> String {
    let Ok(ts) = jiff::Timestamp::from_millisecond(unix_ms) else {
        return String::new();
    };
    let z = jiff::ZonedDateTime::new(ts, jiff::tz::TimeZone::system());
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        z.year(),
        z.month(),
        z.day(),
        z.hour(),
        z.minute(),
        z.second()
    )
}

impl Render for AppSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let local_audio = self.store.read(cx).local_audio().clone();
        if (self.input_vol_slider.read(cx).value().end() - local_audio.input_volume).abs() > 0.5 {
            self.input_vol_slider.update(cx, |s, cx| {
                s.set_value(local_audio.input_volume, window, cx)
            });
        }
        if (self.output_vol_slider.read(cx).value().end() - local_audio.output_volume).abs() > 0.5 {
            self.output_vol_slider.update(cx, |s, cx| {
                s.set_value(local_audio.output_volume, window, cx)
            });
        }
        let normalized_vad = normalize_vad_threshold_dbfs(local_audio.vad_threshold);
        if (self.vad_slider.read(cx).value().end() - normalized_vad).abs() > 0.5 {
            self.vad_slider
                .update(cx, |s, cx| s.set_value(normalized_vad, window, cx));
        }
        let bg = self.store.read(cx).background_settings().clone();
        let bg_opacity_pct = (bg.opacity * 100.0).round();
        if (self.bg_opacity_slider.read(cx).value().end() - bg_opacity_pct).abs() > 0.5 {
            self.bg_opacity_slider
                .update(cx, |s, cx| s.set_value(bg_opacity_pct, window, cx));
        }
        let bg_blur = bg.blur_px.round();
        if (self.bg_blur_slider.read(cx).value().end() - bg_blur).abs() > 0.5 {
            self.bg_blur_slider
                .update(cx, |s, cx| s.set_value(bg_blur, window, cx));
        }

        let requested_tab = match self.store.read(cx).active_overlay() {
            ActiveOverlay::AppSettings(tab) => tab,
            _ => AppSettingsTab::default(),
        };
        self.sync_selected_page(requested_tab, cx);

        let ui_scale_pct = u32::from(self.store.read(cx).ui_scale().percent());
        let (sidebar_w, sidebar_range) = scaled_settings_sidebar(cx);
        let settings = Settings::new(("client-app-settings", ui_scale_pct))
            .state(&self.settings_state)
            .with_group_variant(GroupBoxVariant::Outline)
            .sidebar_width(sidebar_w)
            .sidebar_size_range(sidebar_range)
            .section(
                SettingSection::new(t!("app.personal_settings.section_client").to_string())
                    .page(self.build_appearance_page(cx))
                    .page(self.build_audio_page(cx))
                    .page(self.build_recording_page())
                    .page(self.build_zephyrpass_page())
                    .page(self.build_developer_page())
                    .page(self.build_about_page()),
            );

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                header_bar(cx)
                    .child(section_heading(t!("app.personal_settings.title")))
                    .child(hover_labeled_button(
                        "app-settings-close",
                        HoverButtonKind::Outline,
                        IconName::X,
                        t!("app.common.close"),
                        Size::Small,
                        false,
                        {
                            let store = self.store.clone();
                            move |btn| {
                                btn.on_click(move |_, _, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.set_overlay(ActiveOverlay::None, cx);
                                    });
                                })
                            }
                        },
                    )),
            )
            .child(div().flex_1().min_h_0().w_full().child(settings))
    }
}

#[allow(clippy::too_many_arguments)]
fn hotkey_setting_item(
    item_id: &'static str,
    field_id: &'static str,
    title: String,
    allow_standalone_modifier: bool,
    default_value: String,
    store: Entity<AppStore>,
    read_field: fn(&LocalAudioSettings) -> &str,
    write_field: fn(&mut LocalAudioSettings, String),
) -> SettingItem {
    let field = hotkey_setting_field(
        field_id,
        allow_standalone_modifier,
        default_value,
        {
            let store = store.clone();
            move |cx| read_field(store.read(cx).local_audio()).to_owned().into()
        },
        {
            let store = store.clone();
            move |val, cx| {
                with_store(&store, cx, |s, cx| {
                    s.update_local_audio(|audio| write_field(audio, val), cx);
                });
            }
        },
        move |recording, recorder_id, cx| {
            with_store(&store, cx, |s, cx| {
                s.set_hotkey_capture_active(recorder_id, recording, cx);
            });
        },
    );

    SettingItem::new(title, field)
        .layout(Axis::Horizontal)
        .id(item_id)
}

// Renders a live miniature 3-column workspace preview mirroring the real translucent chrome,
// sidebars, voice cards, and floating capsule over the active wallpaper (or an empty state).
fn render_background_workspace_preview(
    wallpaper: Option<Arc<RenderImage>>,
    opacity: f32,
    cx: &App,
) -> impl IntoElement {
    let has_wallpaper = wallpaper.is_some();
    let bar_tint = cx.theme().muted_foreground.opacity(0.28);
    let strong_tint = cx.theme().muted_foreground.opacity(0.42);
    let border = cx.theme().border;

    v_flex()
        .relative()
        .w_full()
        .h(ui_rem(148.))
        .rounded_lg()
        .overflow_hidden()
        .border_1()
        .border_color(border)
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
                .h(ui_rem(14.))
                .px_2()
                .items_center()
                .justify_between()
                .bg(chrome_surface_bg(has_wallpaper, cx))
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .w(ui_rem(32.))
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
                        .w(ui_rem(22.))
                        .h_full()
                        .py_1p5()
                        .gap_1p5()
                        .items_center()
                        .bg(chrome_surface_bg(has_wallpaper, cx))
                        .border_r_1()
                        .border_color(border)
                        .child(div().size(ui_rem(11.)).rounded_sm().bg(strong_tint))
                        .child(div().size(ui_rem(11.)).rounded_sm().bg(bar_tint))
                        .child(div().size(ui_rem(11.)).rounded_sm().bg(bar_tint)),
                )
                // Miniature L1 channel sidebar
                .child(
                    v_flex()
                        .w(ui_rem(66.))
                        .h_full()
                        .p_2()
                        .gap_1p5()
                        .bg(sidebar_surface_bg(has_wallpaper, cx))
                        .border_r_1()
                        .border_color(border)
                        .child(
                            div()
                                .w(ui_rem(38.))
                                .h(ui_rem(5.))
                                .rounded_full()
                                .bg(strong_tint),
                        )
                        .child(
                            div()
                                .w(ui_rem(48.))
                                .h(ui_rem(4.))
                                .rounded_full()
                                .bg(bar_tint),
                        )
                        .child(
                            div()
                                .w(ui_rem(42.))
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
                                .h(ui_rem(16.))
                                .px_2()
                                .items_center()
                                .bg(stage_header_bg(has_wallpaper, cx))
                                .border_b_1()
                                .border_color(border)
                                .child(
                                    div()
                                        .w(ui_rem(44.))
                                        .h(ui_rem(4.))
                                        .rounded_full()
                                        .bg(strong_tint),
                                ),
                        )
                        .child(if has_wallpaper {
                            v_flex()
                                .flex_1()
                                .w_full()
                                .p_2()
                                .gap_1p5()
                                .justify_between()
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .w_full()
                                        .gap_1p5()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .h(ui_rem(52.))
                                                .rounded_md()
                                                .bg(workspace_card_bg(true, cx))
                                                .border_1()
                                                .border_color(border)
                                                .items_center()
                                                .justify_center()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .size(ui_rem(14.))
                                                        .rounded_full()
                                                        .bg(strong_tint),
                                                )
                                                .child(
                                                    div()
                                                        .w(ui_rem(28.))
                                                        .h(ui_rem(4.))
                                                        .rounded_full()
                                                        .bg(bar_tint),
                                                ),
                                        )
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .h(ui_rem(52.))
                                                .rounded_md()
                                                .bg(workspace_card_bg(true, cx))
                                                .border_1()
                                                .border_color(border)
                                                .items_center()
                                                .justify_center()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .size(ui_rem(14.))
                                                        .rounded_full()
                                                        .bg(strong_tint),
                                                )
                                                .child(
                                                    div()
                                                        .w(ui_rem(24.))
                                                        .h(ui_rem(4.))
                                                        .rounded_full()
                                                        .bg(bar_tint),
                                                ),
                                        ),
                                )
                                .child(
                                    h_flex().w_full().justify_center().child(
                                        h_flex()
                                            .h(ui_rem(16.))
                                            .px_2()
                                            .gap_1p5()
                                            .items_center()
                                            .rounded_md()
                                            .bg(floating_capsule_bg(true, cx))
                                            .border_1()
                                            .border_color(border)
                                            .child(
                                                div()
                                                    .w(ui_rem(18.))
                                                    .h(ui_rem(4.))
                                                    .rounded_full()
                                                    .bg(strong_tint),
                                            )
                                            .child(div().size(ui_rem(7.)).rounded_sm().bg(bar_tint))
                                            .child(
                                                div().size(ui_rem(7.)).rounded_sm().bg(bar_tint),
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
                                .gap_1()
                                .child(
                                    Icon::new(IconName::Image)
                                        .size(ui_rem(18.))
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
                        .w(ui_rem(54.))
                        .h_full()
                        .p_2()
                        .gap_1p5()
                        .bg(sidebar_surface_bg(has_wallpaper, cx))
                        .border_l_1()
                        .border_color(border)
                        .child(
                            div()
                                .w(ui_rem(24.))
                                .h(ui_rem(4.))
                                .rounded_full()
                                .bg(bar_tint),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(div().size(ui_rem(7.)).rounded_full().bg(strong_tint))
                                .child(div().flex_1().h(ui_rem(4.)).rounded_full().bg(bar_tint)),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(div().size(ui_rem(7.)).rounded_full().bg(strong_tint))
                                .child(div().flex_1().h(ui_rem(4.)).rounded_full().bg(bar_tint)),
                        ),
                ),
        )
}
