//! Hover-triggered quick control flyouts anchored above the floating voice control bar
//! (microphone devices & gain, speaker devices & volume, desktop audio sources with cascading
//! window submenu, and live `voice.stats` telemetry preview).

use crate::app::{ActiveOverlay, AppSettingsTab, AppStore, CapsuleFlyout, with_store};
use crate::ui::components::{
    HoverButtonKind, ai_noise_suppression_short_label, audio_device_label,
    desktop_quick_source_label, desktop_source_icon, desktop_source_label, hover_button,
    hover_surface, lerp_oklab, noise_suppression_label, noise_suppression_short_label, status_dot,
    volume_slider_header,
};
use crate::ui::tokens::{
    POPOVER_WIDTH, PopoverEnterDirection, animate_popover_enter, interactive_hover_bg,
    interactive_selected_bg, tabular_numerals, ui_rem,
};
use client_core::model::{
    CongestionLevel, DesktopAudioSourceEntry, DesktopAudioSourceKind, LocalAiNoiseSuppressionMode,
    LocalInputMode, LocalNoiseSuppressionLevel, MAX_AUDIO_VOLUME_PERCENT,
    MAX_DESKTOP_AUDIO_VOLUME_PERCENT, RecordingPhase, VoiceStats, filter_fallback_desktop_windows,
    format_recording_duration, resolve_quick_source_window,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, ThemeStyled as _, h_flex,
    scroll::ScrollableElement as _,
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, Rems, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, anchored, deferred, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

// Persistent slider states and change subscriptions for the 3 floating-bar volume sliders.
struct CapsuleAudioSliders {
    input: Entity<SliderState>,
    output: Entity<SliderState>,
    desktop: Entity<SliderState>,
    _subscriptions: Vec<Subscription>,
}

// Acquires or synchronizes the persistent slider entities for input, output, and desktop audio.
fn use_capsule_audio_sliders(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> (
    Entity<SliderState>,
    Entity<SliderState>,
    Entity<SliderState>,
) {
    let audio = store.read(cx).local_audio().clone();
    let sliders = window.use_keyed_state("capsule-audio-sliders", cx, |_, cx| {
        let input = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(MAX_AUDIO_VOLUME_PERCENT)
                .step(1.0)
                .default_value(audio.input_volume)
        });
        let output = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(MAX_AUDIO_VOLUME_PERCENT)
                .step(1.0)
                .default_value(audio.output_volume)
        });
        let desktop = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(MAX_DESKTOP_AUDIO_VOLUME_PERCENT)
                .step(1.0)
                .default_value(audio.desktop_volume)
        });

        let input_sub = cx.subscribe(&input, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let volume = val.end();
                    with_store(&store, cx, |s, cx| {
                        s.update_local_audio(|a| a.input_volume = volume, cx);
                    });
                }
            }
        });
        let output_sub = cx.subscribe(&output, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let volume = val.end();
                    with_store(&store, cx, |s, cx| {
                        s.update_local_audio(|a| a.output_volume = volume, cx);
                    });
                }
            }
        });
        let desktop_sub = cx.subscribe(&desktop, {
            let store = store.clone();
            move |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(val) = event {
                    let volume = val.end();
                    with_store(&store, cx, |s, cx| {
                        s.update_local_audio(|a| a.desktop_volume = volume, cx);
                    });
                }
            }
        });

        CapsuleAudioSliders {
            input,
            output,
            desktop,
            _subscriptions: vec![input_sub, output_sub, desktop_sub],
        }
    });

    let (input_slider, output_slider, desktop_slider) = {
        let s = sliders.read(cx);
        (s.input.clone(), s.output.clone(), s.desktop.clone())
    };
    if (input_slider.read(cx).value().end() - audio.input_volume).abs() > 0.5 {
        input_slider.update(cx, |s, cx| s.set_value(audio.input_volume, window, cx));
    }
    if (output_slider.read(cx).value().end() - audio.output_volume).abs() > 0.5 {
        output_slider.update(cx, |s, cx| s.set_value(audio.output_volume, window, cx));
    }
    if (desktop_slider.read(cx).value().end() - audio.desktop_volume).abs() > 0.5 {
        desktop_slider.update(cx, |s, cx| s.set_value(audio.desktop_volume, window, cx));
    }
    (input_slider, output_slider, desktop_slider)
}

/// Wraps a floating voice bar button with a hover-triggered flyout anchored cleanly above it.
///
/// Uses an invisible `pb_2` (`8px`) hover bridge directly below the floating card combined with
/// `AppStore`'s `220ms` grace timer so moving the pointer from the trigger up into the flyout or
/// across into a nested submenu never flickers closed, and tracks left-button capture interaction
/// so dragging controls inside the flyout (such as volume sliders) keeps the panel open even
/// while GPUI suppresses `on_hover` during active drags.
pub fn render_capsule_hover_slot<T: IntoElement>(
    slot_id: &'static str,
    kind: CapsuleFlyout,
    anchor: Anchor,
    store: &Entity<AppStore>,
    trigger: T,
    flyout_body: Option<AnyElement>,
    cx: &App,
) -> impl IntoElement + use<T> {
    let is_open = store.read(cx).capsule_flyout() == Some(kind);
    let align_right = matches!(anchor, Anchor::BottomRight | Anchor::TopRight);

    div()
        .id(slot_id)
        .relative()
        .flex_shrink_0()
        .on_hover({
            let store = store.clone();
            move |hovered, _, cx| {
                with_store(&store, cx, |s, cx| {
                    s.set_capsule_trigger_hovered(kind, *hovered, cx);
                });
            }
        })
        .child(trigger)
        .when(is_open, |slot| {
            slot.when_some(flyout_body, |slot, body| {
                slot.child(
                    div()
                        .absolute()
                        .top_0()
                        .map(|d| if align_right { d.right_0() } else { d.left_0() })
                        .child(
                            deferred(
                                anchored()
                                    .anchor(anchor)
                                    .snap_to_window_with_margin(px(8.))
                                    .child(
                                        // Place `.occlude()` on the SAME element as `.on_hover`
                                        // (never on a child inside it) because GPUI's `BlockMouse`
                                        // hitbox stops hover hit-testing from reaching ancestors.
                                        // Track left-button capture press/release as well because
                                        // GPUI forces `on_hover(false)` whenever a child `on_drag`
                                        // (such as `Slider`) is active or the pointer leaves bounds.
                                        div()
                                            .id((slot_id, 1_u64))
                                            .pb_2()
                                            .occlude()
                                            .on_hover({
                                                let store = store.clone();
                                                move |hovered, _, cx| {
                                                    with_store(&store, cx, |s, cx| {
                                                        s.set_capsule_panel_hovered(*hovered, cx);
                                                    });
                                                }
                                            })
                                            .capture_any_mouse_down({
                                                let store = store.clone();
                                                move |event, _, cx| {
                                                    if event.button == MouseButton::Left {
                                                        with_store(&store, cx, |s, cx| {
                                                            s.set_capsule_panel_interacting(
                                                                true, cx,
                                                            );
                                                        });
                                                    }
                                                }
                                            })
                                            .capture_any_mouse_up({
                                                let store = store.clone();
                                                move |event, _, cx| {
                                                    if event.button == MouseButton::Left {
                                                        with_store(&store, cx, |s, cx| {
                                                            s.set_capsule_panel_interacting(
                                                                false, cx,
                                                            );
                                                        });
                                                    }
                                                }
                                            })
                                            .on_mouse_up_out(MouseButton::Left, {
                                                let store = store.clone();
                                                move |_, _, cx| {
                                                    with_store(&store, cx, |s, cx| {
                                                        s.set_capsule_panel_interacting(false, cx);
                                                    });
                                                }
                                            })
                                            .child(body),
                                    ),
                            )
                            .with_priority(1),
                        ),
                )
            })
        })
}

/// Wraps a floating voice bar button with a click-opened flyout anchored cleanly above it.
///
/// Unlike hover-triggered slots, the popup opens only on explicit click and dismisses when
/// clicking outside the popup/submenu, clicking the trigger again, or pressing Escape.
pub fn render_capsule_click_slot<T: IntoElement>(
    slot_id: &'static str,
    kind: CapsuleFlyout,
    anchor: Anchor,
    store: &Entity<AppStore>,
    trigger: T,
    flyout_body: Option<AnyElement>,
    cx: &App,
) -> impl IntoElement + use<T> {
    let is_open = store.read(cx).capsule_flyout() == Some(kind);
    let align_right = matches!(anchor, Anchor::BottomRight | Anchor::TopRight);

    div()
        .id(slot_id)
        .relative()
        .flex_shrink_0()
        .on_hover({
            let store = store.clone();
            move |hovered, _, cx| {
                with_store(&store, cx, |s, _| {
                    s.set_desktop_trigger_hovered(*hovered);
                });
            }
        })
        .child(trigger)
        .when(is_open, |slot| {
            slot.when_some(flyout_body, |slot, body| {
                let store_out = store.clone();
                slot.child(
                    div()
                        .absolute()
                        .top_0()
                        .map(|d| if align_right { d.right_0() } else { d.left_0() })
                        .child(
                            deferred(
                                anchored()
                                    .anchor(anchor)
                                    .snap_to_window_with_margin(px(8.))
                                    .child(
                                        div()
                                            .id((slot_id, 1_u64))
                                            .pb_2()
                                            .occlude()
                                            .on_mouse_down_out(move |_, _, cx| {
                                                let state = store_out.read(cx);
                                                if state.is_desktop_trigger_hovered()
                                                    || state.is_capsule_submenu_hovered()
                                                {
                                                    return;
                                                }
                                                with_store(&store_out, cx, |s, cx| {
                                                    s.close_capsule_flyout(cx);
                                                });
                                            })
                                            .child(body),
                                    ),
                            )
                            .with_priority(1),
                        ),
                )
            })
        })
}

/// Renders the microphone hover flyout: input device radio list, push-to-talk switch,
/// audio settings jump button, and input gain slider.
pub fn render_mic_flyout(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (input_slider, _, _) = use_capsule_audio_sliders(store, window, cx);
    let audio = store.read(cx).local_audio().clone();
    let input_devices = store.read(cx).input_devices().to_vec();
    let is_ptt = audio.input_mode == LocalInputMode::PushToTalk;

    let list_max_h = flyout_list_max_h(208., 310., window);
    let surface = v_flex()
        .id("capsule-mic-flyout")
        .w(POPOVER_WIDTH)
        .popover_style(cx)
        .p_3()
        .gap_2()
        .child(flyout_section_heading(
            t!("app.personal_settings.input_device"),
            cx,
        ))
        .child(
            v_flex()
                .max_h(list_max_h)
                .overflow_y_scrollbar()
                .gap_0p5()
                .children(input_devices.into_iter().enumerate().map(|(idx, dev)| {
                    let selected = audio.input_device == dev.id;
                    let label = audio_device_label(&dev);
                    let dev_id = dev.id;
                    let store = store.clone();
                    render_device_radio_row(
                        ("mic-dev-opt", idx),
                        label,
                        selected,
                        move |_, _, cx| {
                            let dev_id = dev_id.clone();
                            with_store(&store, cx, |s, cx| {
                                s.update_local_audio(|a| a.input_device = dev_id, cx);
                            });
                        },
                        cx,
                    )
                })),
        )
        .child(flyout_divider(cx))
        .child(
            v_flex()
                .gap_0p5()
                .child(
                    h_flex()
                        .w_full()
                        .h_8()
                        .px_2()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .min_w_0()
                                        .line_height(ui_rem(16.))
                                        .truncate()
                                        .text_xs()
                                        .child(t!("app.personal_settings.mode_ptt")),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("({})", audio.ptt_hotkey)),
                                ),
                        )
                        .child(
                            Switch::new("flyout-ptt-switch")
                                .small()
                                .checked(is_ptt)
                                .on_change({
                                    let store = store.clone();
                                    move |checked, _, cx| {
                                        let mode = if *checked {
                                            LocalInputMode::PushToTalk
                                        } else {
                                            LocalInputMode::Vad
                                        };
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(|a| a.input_mode = mode, cx);
                                        });
                                    }
                                }),
                        ),
                )
                .child(render_more_audio_settings_row(
                    "mic-more-audio-settings",
                    store,
                    cx,
                )),
        )
        .child(flyout_divider(cx))
        .child({
            let server_muted_voice = store.read(cx).is_self_server_muted_voice();
            let effective_mic_muted = audio.is_mic_muted() || server_muted_voice;
            render_volume_slider_section(
                "flyout-mic-mute-toggle",
                t!("app.voice.input_volume"),
                audio.input_volume,
                &input_slider,
                if effective_mic_muted {
                    IconName::MicOff
                } else {
                    IconName::Mic
                },
                effective_mic_muted,
                {
                    let store = store.clone();
                    move |_, _, cx| {
                        with_store(&store, cx, |s, cx| s.toggle_local_mic(cx));
                    }
                },
                cx,
            )
        });
    animate_popover_enter(
        "capsule-mic-flyout-enter",
        PopoverEnterDirection::Up,
        surface,
        cx,
    )
    .into_any_element()
}

/// Renders the speaker hover flyout: output device radio list, audio settings jump button,
/// and playback volume slider.
pub fn render_speaker_flyout(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (_, output_slider, _) = use_capsule_audio_sliders(store, window, cx);
    let audio = store.read(cx).local_audio().clone();
    let output_devices = store.read(cx).output_devices().to_vec();

    let list_max_h = flyout_list_max_h(208., 310., window);
    let surface = v_flex()
        .id("capsule-speaker-flyout")
        .w(POPOVER_WIDTH)
        .popover_style(cx)
        .p_3()
        .gap_2()
        .child(flyout_section_heading(
            t!("app.personal_settings.output_device"),
            cx,
        ))
        .child(
            v_flex()
                .max_h(list_max_h)
                .overflow_y_scrollbar()
                .gap_0p5()
                .children(output_devices.into_iter().enumerate().map(|(idx, dev)| {
                    let selected = audio.output_device == dev.id;
                    let label = audio_device_label(&dev);
                    let dev_id = dev.id;
                    let store = store.clone();
                    render_device_radio_row(
                        ("spk-dev-opt", idx),
                        label,
                        selected,
                        move |_, _, cx| {
                            let dev_id = dev_id.clone();
                            with_store(&store, cx, |s, cx| {
                                s.update_local_audio(|a| a.output_device = dev_id, cx);
                            });
                        },
                        cx,
                    )
                })),
        )
        .child(flyout_divider(cx))
        .child(render_more_audio_settings_row(
            "spk-more-audio-settings",
            store,
            cx,
        ))
        .child(flyout_divider(cx))
        .child(render_volume_slider_section(
            "flyout-spk-mute-toggle",
            t!("app.voice.output_volume"),
            audio.output_volume,
            &output_slider,
            if audio.is_deafened() {
                IconName::VolumeOff
            } else {
                IconName::Volume2
            },
            audio.is_deafened(),
            {
                let store = store.clone();
                move |_, _, cx| {
                    with_store(&store, cx, |s, cx| s.toggle_local_deafen(cx));
                }
            },
            cx,
        ));
    animate_popover_enter(
        "capsule-speaker-flyout-enter",
        PopoverEnterDirection::Up,
        surface,
        cx,
    )
    .into_any_element()
}

/// Renders the click-triggered desktop audio source picker: selectable audio sources with icons,
/// cascading "Other Sources" running-window submenu, volume slider, and a Stop Sharing button
/// whenever sharing is active.
pub fn render_desktop_audio_flyout(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (_, _, desktop_slider) = use_capsule_audio_sliders(store, window, cx);
    let audio = store.read(cx).local_audio().clone();
    let other_open = store.read(cx).desktop_other_sources_open();
    let primary_sources = store.read(cx).desktop_audio_sources().to_vec();
    let running_windows = store.read(cx).running_audio_windows().to_vec();
    let quick_sources = audio.desktop_quick_sources.clone();
    let fallback_windows: Vec<DesktopAudioSourceEntry> =
        filter_fallback_desktop_windows(&running_windows, &quick_sources)
            .into_iter()
            .cloned()
            .collect();
    let active_source = audio
        .local_desktop_audio_sharing
        .then_some(audio.desktop_source.as_deref())
        .flatten();
    let custom_window_selected = active_source.is_some_and(|src| {
        fallback_windows
            .iter()
            .any(|entry| entry.id.as_str() == src)
    });

    let quick_list_max_h = flyout_list_max_h(240., 340., window);
    let submenu_list_max_h = flyout_list_max_h(280., 180., window);
    let surface = v_flex()
        .id("capsule-desktop-flyout")
        .w(POPOVER_WIDTH)
        .popover_style(cx)
        .p_3()
        .gap_2()
        .child(flyout_section_heading(t!("app.voice.audio_sources"), cx))
        .child(
            v_flex()
                .gap_0p5()
                .child(
                    v_flex()
                        .max_h(quick_list_max_h)
                        .overflow_y_scrollbar()
                        .gap_0p5()
                        .children(quick_sources.into_iter().enumerate().map(|(idx, preset)| {
                    let matched =
                        resolve_quick_source_window(&preset, &running_windows, active_source)
                            .cloned();
                    let is_running = matched.is_some();
                    let display_label = desktop_quick_source_label(&preset);
                    let icon = desktop_source_icon(preset.kind);
                    let selected = matched
                        .as_ref()
                        .is_some_and(|win| active_source == Some(win.id.as_str()));
                    let has_active_audio = matched.as_ref().is_some_and(|win| win.has_active_audio);
                    let store_hover = store.clone();
                    let store_click = store.clone();

                    let row_id = ("desk-quick-opt", idx);
                    hover_surface(row_id, move |t, cx| {
                        h_flex()
                            .id(row_id)
                            .w_full()
                            .h_8()
                            .px_2()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .rounded_md()
                            .when(is_running, |row| {
                                row.cursor_pointer().bg(lerp_oklab(
                                    cx.theme().transparent,
                                    interactive_hover_bg(false, cx),
                                    t,
                                ))
                            })
                            .when(!is_running, |row| row.opacity(0.6))
                            .when_some(matched, |row, win_entry| {
                                let target_id = win_entry.id;
                                row.on_click(move |_, _, cx| {
                                    let target_id = target_id.clone();
                                    with_store(&store_click, cx, |s, cx| {
                                        s.start_local_desktop_audio(target_id, cx);
                                    });
                                })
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
                                            .text_color(if selected {
                                                cx.theme().success
                                            } else {
                                                cx.theme().muted_foreground
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .line_height(ui_rem(16.))
                                            .truncate()
                                            .text_xs()
                                            .when(!has_active_audio && !selected, |d| {
                                                d.text_color(cx.theme().foreground)
                                            })
                                            .child(display_label),
                                    ),
                            )
                            .map(|row| {
                                if selected {
                                    row.child(
                                        Icon::new(IconName::Check)
                                            .xsmall()
                                            .flex_shrink_0()
                                            .text_color(cx.theme().success),
                                    )
                                } else if has_active_audio {
                                    row.child(status_dot(cx.theme().success, ui_rem(6.)))
                                } else if !is_running {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(t!("app.voice.source_not_running")),
                                    )
                                } else {
                                    row
                                }
                            })
                    })
                    .enabled(is_running)
                    .on_hover(move |hovered, _, cx| {
                        if *hovered {
                            with_store(&store_hover, cx, |s, cx| {
                                s.set_desktop_other_sources_open(false, cx);
                            });
                        }
                    })
                }))
                .children(
                    primary_sources
                        .into_iter()
                        .filter(|s| s.kind == DesktopAudioSourceKind::SystemLoopback)
                        .enumerate()
                        .map(|(idx, source)| {
                            let selected = active_source == Some(source.id.as_str());
                            let display_label = desktop_source_label(&source);
                            let icon = desktop_source_icon(source.kind);
                            let source_id = source.id;
                            let store_hover = store.clone();
                            let store_click = store.clone();

                            let row_id = ("desk-src-opt", idx);
                            hover_surface(row_id, move |t, cx| {
                                h_flex()
                                    .id(row_id)
                                    .w_full()
                                    .h_8()
                                    .px_2()
                                    .gap_2()
                                    .items_center()
                                    .justify_between()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(lerp_oklab(
                                        cx.theme().transparent,
                                        interactive_hover_bg(false, cx),
                                        t,
                                    ))
                                    .on_click(move |_, _, cx| {
                                        let source_id = source_id.clone();
                                        with_store(&store_click, cx, |s, cx| {
                                            s.start_local_desktop_audio(source_id, cx);
                                        });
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
                                                    .text_color(if selected {
                                                        cx.theme().success
                                                    } else {
                                                        cx.theme().muted_foreground
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .line_height(ui_rem(16.))
                                                    .truncate()
                                                    .text_xs()
                                                    .child(display_label),
                                            ),
                                    )
                                    .when(selected, |row| {
                                        row.child(
                                            Icon::new(IconName::Check)
                                                .xsmall()
                                                .flex_shrink_0()
                                                .text_color(cx.theme().success),
                                        )
                                    })
                            })
                            .on_hover(move |hovered, _, cx| {
                                if *hovered {
                                    with_store(&store_hover, cx, |s, cx| {
                                        s.set_desktop_other_sources_open(false, cx);
                                    });
                                }
                            })
                        }),
                ),
                )
                .child(
                    div()
                        .id("desk-other-sources-wrap")
                        .relative()
                        .on_hover({
                            let store = store.clone();
                            move |hovered, _, cx| {
                                if *hovered {
                                    with_store(&store, cx, |s, cx| {
                                        s.set_desktop_other_sources_open(true, cx);
                                    });
                                }
                            }
                        })
                        .child({
                            let other_selected = other_open || custom_window_selected;
                            hover_surface("desk-other-sources-row", move |t, cx| {
                                h_flex()
                                    .id("desk-other-sources-row")
                                    .w_full()
                                    .h_8()
                                    .px_2()
                                    .gap_2()
                                    .items_center()
                                    .justify_between()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(if other_selected {
                                        interactive_selected_bg(false, cx)
                                    } else {
                                        lerp_oklab(
                                            cx.theme().transparent,
                                            interactive_hover_bg(false, cx),
                                            t,
                                        )
                                    })
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                Icon::new(IconName::AppWindow)
                                                    .small()
                                                    .flex_shrink_0()
                                                    .text_color(if custom_window_selected {
                                                        cx.theme().success
                                                    } else {
                                                        cx.theme().muted_foreground
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .line_height(ui_rem(16.))
                                                    .truncate()
                                                    .text_xs()
                                                    .child(t!("app.voice.other_sources")),
                                            ),
                                    )
                                    .child(
                                        Icon::new(IconName::ChevronRight)
                                            .xsmall()
                                            .flex_shrink_0()
                                            .text_color(cx.theme().muted_foreground),
                                    )
                            })
                            .enabled(!other_selected)
                        })
                        .when(other_open, |wrap| {
                            wrap.child(
                                div().absolute().bottom_0().right(ui_rem(-12.)).child(
                                    deferred(
                                        anchored()
                                            .anchor(Anchor::BottomLeft)
                                            .snap_to_window_with_margin(px(8.))
                                            .child(
                                                div()
                                                    .id("desk-other-submenu-bridge")
                                                    .pl_2()
                                                    .occlude()
                                                    .on_hover({
                                                        let store = store.clone();
                                                        move |hovered, _, cx| {
                                                            with_store(&store, cx, |s, cx| {
                                                                s.set_capsule_submenu_hovered(
                                                                    *hovered, cx,
                                                                );
                                                            });
                                                        }
                                                    })
                                                    .child(animate_popover_enter(
                                                        "desk-other-submenu-enter",
                                                        PopoverEnterDirection::Right,
                                                        v_flex()
                                                            .id("desk-other-submenu")
                                                            .w(POPOVER_WIDTH)
                                                            .popover_style(cx)
                                                            .child(
                                                                v_flex()
                                                                    .w_full()
                                                                    .max_h(submenu_list_max_h)
                                                                    .overflow_y_scrollbar()
                                                                    .p_2()
                                                                    .gap_0p5()
                                                            .when(fallback_windows.is_empty(), |menu| {
                                                                menu.child(
                                                                    div()
                                                                        .px_2()
                                                                        .py_1p5()
                                                                        .text_xs()
                                                                        .text_color(
                                                                            cx.theme()
                                                                                .muted_foreground,
                                                                        )
                                                                        .child(t!(
                                                                            "app.voice.no_other_sources"
                                                                        )),
                                                                )
                                                            })
                                                            .children(
                                                                fallback_windows
                                                                    .into_iter()
                                                                    .enumerate()
                                                                    .map(|(idx, win_src)| {
                                                                        let selected = active_source
                                                                            == Some(
                                                                                win_src.id.as_str(),
                                                                            );
                                                                        let has_audio =
                                                                            win_src.has_active_audio;
                                                                        let label =
                                                                            desktop_source_label(
                                                                                &win_src,
                                                                            );
                                                                        let source_id = win_src.id;
                                                                        let store = store.clone();
                                                                        let row_id = (
                                                                            "desk-win-opt",
                                                                            idx,
                                                                        );
                                                                        hover_surface(row_id, move |t, cx| {
                                                                            h_flex()
                                                                                .id(row_id)
                                                                                .w_full()
                                                                                .h_8()
                                                                                .px_2()
                                                                                .gap_2()
                                                                                .items_center()
                                                                                .justify_between()
                                                                                .rounded_md()
                                                                                .cursor_pointer()
                                                                                .bg(lerp_oklab(
                                                                                    cx.theme()
                                                                                        .transparent,
                                                                                    interactive_hover_bg(false, cx),
                                                                                    t,
                                                                                ))
                                                                                .on_click(move |_, _, cx| {
                                                                                    let source_id = source_id.clone();
                                                                                    with_store(
                                                                                        &store,
                                                                                        cx,
                                                                                        |s, cx| {
                                                                                            s.start_local_desktop_audio(
                                                                                                source_id,
                                                                                                cx,
                                                                                            );
                                                                                            s.set_desktop_other_sources_open(
                                                                                                false,
                                                                                                cx,
                                                                                            );
                                                                                        },
                                                                                    );
                                                                                })
                                                                                .child(
                                                                                    div()
                                                                                        .flex_1()
                                                                                        .min_w_0()
                                                                                        .line_height(ui_rem(16.))
                                                                                        .truncate()
                                                                                        .text_xs()
                                                                                        .child(label),
                                                                                )
                                                                                .map(|row| {
                                                                                    if selected {
                                                                                        row.child(
                                                                                            Icon::new(
                                                                                                IconName::Check,
                                                                                            )
                                                                                            .xsmall()
                                                                                            .flex_shrink_0()
                                                                                            .text_color(
                                                                                                cx.theme().success,
                                                                                            ),
                                                                                        )
                                                                                    } else if has_audio {
                                                                                        row.child(status_dot(
                                                                                            cx.theme().success,
                                                                                            ui_rem(6.),
                                                                                        ))
                                                                                    } else {
                                                                                        row
                                                                                    }
                                                                                })
                                                                        })
                                                                    }),
                                                            ),
                                                            ),
                                                        cx,
                                                    )),
                                            ),
                                    )
                                    .with_priority(2),
                                ),
                            )
                        }),
                ),
        )
        .child(flyout_divider(cx))
        .child(render_plain_volume_slider_section(
            t!("app.voice.local_desktop_volume"),
            audio.desktop_volume,
            &desktop_slider,
            cx,
        ))
        .when(audio.local_desktop_audio_sharing, |panel| {
            let store = store.clone();
            panel.child(flyout_divider(cx)).child(hover_button(
                "flyout-desk-stop-sharing",
                HoverButtonKind::Danger,
                move |btn| {
                    btn.w_full()
                        .h_8()
                        .px_2p5()
                        .accessibility_label(t!("app.voice.stop_sharing"))
                        .child(
                            h_flex()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .child(Icon::new(IconName::MonitorOff).small().flex_shrink_0())
                                .child(
                                    div()
                                        .line_height(ui_rem(16.))
                                        .text_xs()
                                        .child(t!("app.voice.stop_sharing")),
                                ),
                        )
                        .on_click(move |_, _, cx| {
                            with_store(&store, cx, |s, cx| {
                                s.stop_local_desktop_audio(cx);
                                s.close_capsule_flyout(cx);
                            });
                        })
                },
            ))
        });
    animate_popover_enter(
        "capsule-desktop-flyout-enter",
        PopoverEnterDirection::Up,
        surface,
        cx,
    )
    .into_any_element()
}

// Wider popover width accommodating bidirectional (`↑ up • ↓ down`) telemetry readouts on a
// single line across both English and Chinese locales without truncation.
const SIGNAL_FLYOUT_WIDTH: Rems = ui_rem(288.);

/// Renders the live `voice.stats` telemetry diagnostics hover preview card.
pub fn render_signal_flyout(stats: &VoiceStats, encrypted: bool, cx: &App) -> AnyElement {
    let single_row = |label: SharedString, value: String| {
        h_flex()
            .w_full()
            .px_2()
            .items_center()
            .justify_between()
            .gap_3()
            .text_xs()
            .line_height(ui_rem(16.))
            .child(div().flex_shrink_0().child(label))
            .child(
                div()
                    .flex_shrink_0()
                    .font_medium()
                    .font_features(tabular_numerals())
                    .whitespace_nowrap()
                    .child(value),
            )
    };

    let directional_row = |label: SharedString, up: String, down: String| {
        h_flex()
            .w_full()
            .px_2()
            .items_center()
            .justify_between()
            .gap_3()
            .text_xs()
            .line_height(ui_rem(16.))
            .child(div().flex_shrink_0().child(label))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .font_medium()
                    .font_features(tabular_numerals())
                    .whitespace_nowrap()
                    .child(format!("↑ {up}"))
                    .child(div().text_color(cx.theme().muted_foreground).child("•"))
                    .child(format!("↓ {down}")),
            )
    };

    let surface = v_flex()
        .id("capsule-signal-flyout")
        .w(SIGNAL_FLYOUT_WIDTH)
        .popover_style(cx)
        .p_3()
        .gap_2()
        .child(flyout_section_heading(
            t!("app.voice.diagnostics_title"),
            cx,
        ))
        .child(flyout_divider(cx))
        .child(
            v_flex()
                .w_full()
                .gap_2()
                .child(single_row(
                    t!("app.voice.latency").into(),
                    format!("{} ms", stats.latency_ms),
                ))
                .child(directional_row(
                    t!("app.voice.jitter").into(),
                    format!("{} ms", stats.jitter_ms),
                    format!("{} ms", stats.downlink_jitter_ms),
                ))
                .child(directional_row(
                    t!("app.voice.packet_loss").into(),
                    format!("{:.1}%", stats.packet_loss_percent),
                    format!("{:.1}%", stats.downlink_packet_loss_percent),
                ))
                .child(directional_row(
                    t!("app.voice.bitrate").into(),
                    format!("{:.1} kbps", stats.bitrate_bps as f64 / 1000.0),
                    format!("{:.1} kbps", stats.downlink_bitrate_bps as f64 / 1000.0),
                ))
                .child(single_row(
                    t!("app.voice.congestion").into(),
                    if stats.congestion_level == CongestionLevel::Overloaded {
                        t!("app.voice.congestion_overloaded").to_string()
                    } else {
                        t!("app.voice.congestion_normal").to_string()
                    },
                ))
                .child(single_row(
                    t!("app.voice.encryption").into(),
                    if encrypted {
                        t!("app.voice.encrypted_aes").to_string()
                    } else {
                        t!("app.voice.unencrypted_plain").to_string()
                    },
                )),
        );
    animate_popover_enter(
        "capsule-signal-flyout-enter",
        PopoverEnterDirection::Up,
        surface,
        cx,
    )
    .into_any_element()
}

// Renders a muted section heading inside a voice bar flyout.
fn flyout_section_heading(title: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    div()
        .px_2()
        .text_xs()
        .line_height(ui_rem(16.))
        .font_medium()
        .text_color(cx.theme().muted_foreground)
        .child(title.into())
}

// Renders a subtle 1px horizontal divider separating sections inside a voice bar flyout.
fn flyout_divider(cx: &App) -> impl IntoElement {
    div().w_full().h(px(1.)).bg(cx.theme().border)
}

// Renders a selectable device row with a right-aligned circular radio indicator.
fn render_device_radio_row(
    id: (&'static str, usize),
    label: SharedString,
    selected: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    _cx: &App,
) -> impl IntoElement {
    hover_surface(id, move |t, cx| {
        h_flex()
            .id(id)
            .w_full()
            .h_8()
            .px_2()
            .gap_2()
            .items_center()
            .justify_between()
            .rounded_md()
            .cursor_pointer()
            .bg(lerp_oklab(
                cx.theme().transparent,
                interactive_hover_bg(false, cx),
                t,
            ))
            .on_click(on_click)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(ui_rem(16.))
                    .truncate()
                    .text_xs()
                    .child(label),
            )
            .child(
                div()
                    .size(ui_rem(16.))
                    .flex_shrink_0()
                    .rounded_full()
                    .border_2()
                    .border_color(if selected {
                        cx.theme().success
                    } else {
                        cx.theme().muted_foreground
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |ring| {
                        ring.child(div().size(ui_rem(8.)).rounded_full().bg(cx.theme().success))
                    }),
            )
    })
}

// Renders one clickable 32px navigation/action row inside a capsule hover flyout.
fn render_flyout_action_row(
    id: &'static str,
    label: impl Into<SharedString>,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = label.into();
    let on_click = std::rc::Rc::new(on_click);
    hover_surface(id, move |t, cx| {
        let on_click = on_click.clone();
        h_flex()
            .id(id)
            .w_full()
            .h_8()
            .px_2()
            .items_center()
            .rounded_md()
            .cursor_pointer()
            .bg(lerp_oklab(
                cx.theme().transparent,
                interactive_hover_bg(false, cx),
                t,
            ))
            .on_click(move |_, window, cx| on_click(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(ui_rem(16.))
                    .truncate()
                    .text_xs()
                    .child(label.clone()),
            )
    })
}

// Renders the "More Audio Settings" navigation row jumping directly to App Settings -> Audio.
fn render_more_audio_settings_row(
    id: &'static str,
    store: &Entity<AppStore>,
    _cx: &App,
) -> impl IntoElement {
    let store = store.clone();
    render_flyout_action_row(id, t!("app.voice.more_audio_settings"), move |_, cx| {
        with_store(&store, cx, |s, cx| {
            s.close_capsule_flyout(cx);
            s.set_overlay(ActiveOverlay::AppSettings(AppSettingsTab::Audio), cx);
        });
    })
}

/// Renders the local voice recording hover flyout: live recording/pre-record status indicator,
/// pre-record toggle, per-channel auto-record toggle, recording settings jump, and folder shortcut.
pub fn render_record_flyout(store: &Entity<AppStore>, cx: &App) -> AnyElement {
    let state = store.read(cx);
    let rec = state.recording_settings().clone();
    let status = state.recording_status().clone();
    let auto_record = state.is_auto_record_current_channel();

    let status_row = match status.phase {
        RecordingPhase::Recording { elapsed_ms, .. } => Some((
            cx.theme().danger,
            t!("app.voice.recording_status_live").to_string(),
            format_recording_duration(elapsed_ms),
        )),
        RecordingPhase::PreRecording { buffered_secs } => Some((
            cx.theme().primary,
            t!("app.voice.recording_status_prerecord").to_string(),
            format!(
                "{}s / {}s",
                buffered_secs.min(rec.pre_record_secs),
                rec.pre_record_secs
            ),
        )),
        RecordingPhase::Idle => None,
    };

    let surface = v_flex()
        .id("capsule-record-flyout")
        .w(POPOVER_WIDTH)
        .popover_style(cx)
        .p_3()
        .gap_2()
        .child(
            v_flex()
                .gap_1()
                .when_some(status_row, |col, (dot_color, label, metric)| {
                    col.child(
                        h_flex()
                            .w_full()
                            .h_8()
                            .px_2()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .rounded_md()
                            .bg(cx.theme().secondary)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_2()
                                    .child(status_dot(dot_color, ui_rem(8.)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .mb(ui_rem(1.))
                                            .line_height(ui_rem(16.))
                                            .truncate()
                                            .text_xs()
                                            .font_medium()
                                            .child(label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .mb(ui_rem(1.))
                                    .line_height(ui_rem(16.))
                                    .whitespace_nowrap()
                                    .text_xs()
                                    .font_medium()
                                    .font_features(tabular_numerals())
                                    .child(metric),
                            ),
                    )
                })
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(render_flyout_switch_row(
                            "flyout-pre-record-switch",
                            t!("app.voice.pre_record_toggle", secs = rec.pre_record_secs)
                                .to_string(),
                            rec.pre_record_enabled,
                            {
                                let store = store.clone();
                                move |checked, _, cx| {
                                    let enabled = *checked;
                                    with_store(&store, cx, |s, cx| {
                                        s.update_recording_settings(
                                            |r| r.pre_record_enabled = enabled,
                                            cx,
                                        );
                                    });
                                }
                            },
                        ))
                        .child(render_flyout_switch_row(
                            "flyout-auto-record-channel-switch",
                            t!("app.voice.auto_record_channel"),
                            auto_record,
                            {
                                let store = store.clone();
                                move |checked, _, cx| {
                                    let enabled = *checked;
                                    with_store(&store, cx, |s, cx| {
                                        s.set_auto_record_current_channel(enabled, cx);
                                    });
                                }
                            },
                        )),
                ),
        )
        .child(flyout_divider(cx))
        .child(
            v_flex()
                .gap_0p5()
                .child(render_flyout_action_row(
                    "record-more-settings",
                    t!("app.voice.more_recording_settings"),
                    {
                        let store = store.clone();
                        move |_, cx| {
                            with_store(&store, cx, |s, cx| {
                                s.close_capsule_flyout(cx);
                                s.set_overlay(
                                    ActiveOverlay::AppSettings(AppSettingsTab::Recording),
                                    cx,
                                );
                            });
                        }
                    },
                ))
                .child(render_flyout_action_row(
                    "record-open-folder",
                    t!("app.voice.open_recordings_folder"),
                    {
                        let store = store.clone();
                        move |window, cx| {
                            with_store(&store, cx, |s, cx| {
                                s.close_capsule_flyout(cx);
                                s.open_recordings_folder(window, cx);
                            });
                        }
                    },
                )),
        );
    animate_popover_enter(
        "capsule-record-flyout-enter",
        PopoverEnterDirection::Up,
        surface,
        cx,
    )
    .into_any_element()
}

/// Renders the audio enhancement hover flyout: AI noise cancellation featured block,
/// echo cancellation / AGC / noise suppression switches, and More Audio Settings shortcut.
pub fn render_audio_processing_flyout(store: &Entity<AppStore>, cx: &App) -> AnyElement {
    let audio = store.read(cx).local_audio().clone();

    let surface = v_flex()
        .id("capsule-audio-proc-flyout")
        .w(POPOVER_WIDTH)
        .popover_style(cx)
        .p_3()
        .gap_2()
        .child(render_ai_noise_suppression_picker(
            audio.ai_noise_suppression,
            store,
            cx,
        ))
        .child(flyout_divider(cx))
        .child(
            v_flex()
                .gap_0p5()
                .child(render_flyout_switch_row(
                    "flyout-aec-switch",
                    t!("app.personal_settings.aec_label"),
                    audio.aec_enabled,
                    {
                        let store = store.clone();
                        move |checked, _, cx| {
                            let enabled = *checked;
                            with_store(&store, cx, |s, cx| {
                                s.update_local_audio(|a| a.aec_enabled = enabled, cx);
                            });
                        }
                    },
                ))
                .child(render_flyout_switch_row(
                    "flyout-agc-switch",
                    t!("app.personal_settings.agc_label"),
                    audio.agc_enabled,
                    {
                        let store = store.clone();
                        move |checked, _, cx| {
                            let enabled = *checked;
                            with_store(&store, cx, |s, cx| {
                                s.update_local_audio(|a| a.agc_enabled = enabled, cx);
                            });
                        }
                    },
                ))
                .child(render_noise_suppression_level_picker(
                    audio.noise_suppression,
                    store,
                    cx,
                )),
        )
        .child(flyout_divider(cx))
        .child(render_more_audio_settings_row(
            "audio-proc-more-settings",
            store,
            cx,
        ));
    animate_popover_enter(
        "capsule-audio-proc-flyout-enter",
        PopoverEnterDirection::Up,
        surface,
        cx,
    )
    .into_any_element()
}

// Renders the 4-tier AI noise suppression segmented selector inside the audio flyout.
fn render_ai_noise_suppression_picker(
    selected: LocalAiNoiseSuppressionMode,
    store: &Entity<AppStore>,
    cx: &App,
) -> impl IntoElement {
    let hint_text: SharedString = match selected {
        LocalAiNoiseSuppressionMode::Off => t!("app.personal_settings.ai_ns_hint_off").into(),
        LocalAiNoiseSuppressionMode::Auto => t!("app.personal_settings.ai_ns_hint_auto").into(),
        LocalAiNoiseSuppressionMode::Fast => t!("app.personal_settings.ai_ns_hint_fast").into(),
        LocalAiNoiseSuppressionMode::Quality => {
            t!("app.personal_settings.ai_ns_hint_quality").into()
        }
    };

    v_flex()
        .w_full()
        .px_2()
        .py_1()
        .gap_1p5()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .line_height(ui_rem(16.))
                        .truncate()
                        .text_xs()
                        .font_medium()
                        .child(t!("app.personal_settings.ai_ns_label")),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .line_height(ui_rem(16.))
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(ai_noise_suppression_short_label(selected)),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .p(ui_rem(2.))
                .gap(ui_rem(2.))
                .rounded_md()
                .bg(cx.theme().secondary)
                .children(
                    LocalAiNoiseSuppressionMode::ALL
                        .into_iter()
                        .enumerate()
                        .map(|(idx, mode)| {
                            let is_active = mode == selected;
                            let store = store.clone();
                            let seg_id = ("flyout-ai-ns-mode", idx);
                            hover_surface(seg_id, move |t, cx| {
                                div()
                                    .id(seg_id)
                                    .flex_1()
                                    .h(ui_rem(22.))
                                    .px_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_xs()
                                    .line_height(ui_rem(16.))
                                    .when(is_active, |el| {
                                        el.bg(cx.theme().popover)
                                            .border_1()
                                            .border_color(cx.theme().border)
                                            .font_medium()
                                            .text_color(cx.theme().foreground)
                                    })
                                    .when(!is_active, |el| {
                                        el.text_color(lerp_oklab(
                                            cx.theme().muted_foreground,
                                            cx.theme().foreground,
                                            t,
                                        ))
                                    })
                                    .on_click(move |_, _, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.update_local_audio(
                                                |a| a.set_ai_noise_suppression(mode),
                                                cx,
                                            );
                                        });
                                    })
                                    .child(ai_noise_suppression_short_label(mode))
                            })
                            .enabled(!is_active)
                        }),
                ),
        )
        .child(
            div()
                .text_xs()
                .line_height(ui_rem(16.))
                .text_color(cx.theme().muted_foreground)
                .child(hint_text),
        )
}

// Renders the 5-tier background noise suppression segmented selector inside the audio flyout.
fn render_noise_suppression_level_picker(
    selected: LocalNoiseSuppressionLevel,
    store: &Entity<AppStore>,
    cx: &App,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .px_2()
        .py_1()
        .gap_1p5()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .line_height(ui_rem(16.))
                        .truncate()
                        .text_xs()
                        .child(t!("app.personal_settings.ns_label")),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .line_height(ui_rem(16.))
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(noise_suppression_label(selected)),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .p(ui_rem(2.))
                .gap(ui_rem(2.))
                .rounded_md()
                .bg(cx.theme().secondary)
                .children(LocalNoiseSuppressionLevel::ALL.into_iter().enumerate().map(
                    |(idx, level)| {
                        let is_active = level == selected;
                        let store = store.clone();
                        let seg_id = ("flyout-ns-level", idx);
                        hover_surface(seg_id, move |t, cx| {
                            div()
                                .id(seg_id)
                                .flex_1()
                                .h(ui_rem(22.))
                                .px_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_sm()
                                .cursor_pointer()
                                .text_xs()
                                .line_height(ui_rem(16.))
                                .when(is_active, |el| {
                                    el.bg(cx.theme().popover)
                                        .border_1()
                                        .border_color(cx.theme().border)
                                        .font_medium()
                                        .text_color(cx.theme().foreground)
                                })
                                .when(!is_active, |el| {
                                    el.text_color(lerp_oklab(
                                        cx.theme().muted_foreground,
                                        cx.theme().foreground,
                                        t,
                                    ))
                                })
                                .on_click(move |_, _, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.update_local_audio(
                                            |a| a.set_noise_suppression(level),
                                            cx,
                                        );
                                    });
                                })
                                .child(noise_suppression_short_label(level))
                        })
                        .enabled(!is_active)
                    },
                )),
        )
}

// Renders one 32px switch row inside a capsule hover flyout.
fn render_flyout_switch_row(
    id: &'static str,
    label: impl Into<SharedString>,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .h_8()
        .px_2()
        .gap_2()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .line_height(ui_rem(16.))
                .truncate()
                .text_xs()
                .child(label.into()),
        )
        .child(
            Switch::new(id)
                .small()
                .checked(checked)
                .on_change(on_change),
        )
}

// Renders a labeled volume slider block with live percentage readout and quick mute icon toggle.
#[allow(clippy::too_many_arguments)]
fn render_volume_slider_section(
    toggle_id: &'static str,
    label: impl Into<SharedString>,
    volume: f32,
    slider: &Entity<SliderState>,
    icon: IconName,
    muted: bool,
    on_toggle_mute: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let pct = format!("{}%", volume.round() as i32);

    v_flex()
        .w_full()
        .px_2()
        .gap_2()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .line_height(ui_rem(16.))
                        .truncate()
                        .text_xs()
                        .child(label.into()),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .line_height(ui_rem(16.))
                                .font_features(tabular_numerals())
                                .text_color(cx.theme().muted_foreground)
                                .child(pct),
                        )
                        .child(hover_button(
                            toggle_id,
                            if muted {
                                HoverButtonKind::Danger
                            } else {
                                HoverButtonKind::Ghost
                            },
                            move |btn| btn.xsmall().icon(Icon::new(icon)).on_click(on_toggle_mute),
                        )),
                ),
        )
        .child(Slider::new(slider).horizontal())
}

// Renders a labeled volume slider block with live percentage readout and no quick toggle button.
fn render_plain_volume_slider_section(
    label: impl Into<SharedString>,
    volume: f32,
    slider: &Entity<SliderState>,
    cx: &App,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .px_2()
        .gap_2()
        .child(volume_slider_header(label, volume, false, cx))
        .child(Slider::new(slider).horizontal())
}

// Clamps scrollable flyout list heights against the active viewport height so high UI scales
// (150%–200%) inside 720px–800px windows scroll inside the list instead of clipping above the bar.
fn flyout_list_max_h(desired_at_100: f32, reserved_chrome_at_100: f32, window: &Window) -> Pixels {
    let rem = window.rem_size();
    let desired = ui_rem(desired_at_100).to_pixels(rem);
    let reserved = ui_rem(reserved_chrome_at_100).to_pixels(rem);
    let avail = (window.viewport_size().height - reserved).max(px(120.));
    desired.min(avail)
}
