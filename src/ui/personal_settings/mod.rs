//! Full-screen client-local App Settings overlay built on `gpui-kit`'s native `Settings` component.

mod about;
mod appearance;
mod audio;
mod developer;
mod recording;
mod zephyrpass;

use crate::app::{ActiveOverlay, AppSettingsTab, AppStore, with_store};
use crate::ui::components::{HoverButtonKind, hotkey_setting_field, hover_labeled_button};
use crate::ui::tokens::{
    header_bar, scaled_settings_sidebar, section_heading, tabular_numerals, ui_rem,
};
use client_core::model::{
    LocalAudioSettings, MAX_AUDIO_VOLUME_PERCENT, MAX_BACKGROUND_BLUR_PX, MAX_BACKGROUND_OPACITY,
    MIN_BACKGROUND_OPACITY, VAD_METER_MAX_DBFS, VAD_METER_MIN_DBFS, normalize_vad_threshold_dbfs,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Size,
    group_box::GroupBoxVariant,
    h_flex,
    setting::{SelectIndex, SettingItem, SettingSection, Settings, SettingsState},
    slider::{Slider, SliderEvent, SliderState},
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Axis, Context, Entity, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div,
};
use rust_i18n::t;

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

// Builds a single hotkey recorder setting row bound to one field of `LocalAudioSettings`.
#[allow(clippy::too_many_arguments)]
pub(super) fn hotkey_setting_item(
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

// Renders a standardized `w_64` horizontal setting slider paired with a fixed-width tabular readout
// so every slider across Appearance and Audio settings shares identical track and label alignment.
pub(super) fn render_setting_slider_control(
    slider: &Entity<SliderState>,
    readout: impl Into<SharedString>,
    cx: &App,
) -> gpui_kit::Div {
    h_flex()
        .w_64()
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Slider::new(slider).horizontal()),
        )
        .child(
            div()
                .flex_shrink_0()
                .w(ui_rem(44.))
                .text_right()
                .text_xs()
                .font_features(tabular_numerals())
                .text_color(cx.theme().muted_foreground)
                .child(readout.into()),
        )
}
