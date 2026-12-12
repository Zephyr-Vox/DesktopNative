//! Docked Stage-1 UI Debug Panel (`F12`) for testing personas, locales, voice states,
//! and fault/revocation edge cases without touching real network services.

use crate::app::{AppStore, with_store};
use crate::i18n::AppLocale;
use crate::ui::components::{IconLabel, labeled_button};
use crate::ui::dialogs::open_close_confirm_dialog;
use crate::ui::tokens::{DEBUG_PANEL_WIDTH, HEADER_HEIGHT};
use client_core::model::{AuthRevokedReason, MockPersona};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, StyledExt as _,
    button::{Button, ButtonVariants as _, Toggle, ToggleGroup, ToggleVariants as _},
    h_flex,
    scroll::ScrollableElement as _,
    switch::Switch,
    v_flex,
};
use gpui_kit::{App, Entity, IntoElement, ParentElement as _, Styled as _, div};
use rust_i18n::t;

/// Renders the Stage-1 Mock UI Debug Panel docked on the right edge when toggled open.
pub fn render_debug_panel(store: &Entity<AppStore>, cx: &App) -> impl IntoElement {
    let Some(debug) = store.read(cx).debug_state() else {
        return div().into_any_element();
    };
    let locale = store.read(cx).locale();
    let latency_ms = store.read(cx).simulated_latency_ms();
    let preview_skeleton = store.read(cx).preview_workspace_skeleton();
    let preview_voice_validating = store.read(cx).preview_voice_validating();

    v_flex()
        .w(DEBUG_PANEL_WIDTH)
        .h_full()
        .flex_shrink_0()
        .bg(cx.theme().popover)
        .border_l_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .h(HEADER_HEIGHT)
                .px_3()
                .justify_between()
                .items_center()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    IconLabel::new(IconName::Bug, t!("app.debug.title"))
                        .small()
                        .icon_color(cx.theme().warning)
                        .font_semibold(),
                )
                .child(
                    Button::new("debug-close-btn")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .on_click({
                            let store = store.clone();
                            move |_, _, cx| {
                                with_store(&store, cx, |s, cx| s.toggle_debug_panel(cx));
                            }
                        }),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .p_3()
                .gap_4()
                .overflow_y_scrollbar()
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("app.debug.persona")),
                        )
                        .child(
                            ToggleGroup::new("dbg-persona-group")
                                .outline()
                                .segmented()
                                .single()
                                .small()
                                .w_full()
                                .children(
                                    [
                                        (MockPersona::Owner, t!("app.debug.persona_owner")),
                                        (MockPersona::Admin, t!("app.debug.persona_admin")),
                                        (MockPersona::Member, t!("app.debug.persona_member")),
                                    ]
                                    .into_iter()
                                    .enumerate()
                                    .map(
                                        |(idx, (persona, label))| {
                                            Toggle::new(("dbg-persona", idx))
                                                .flex_1()
                                                .label(label)
                                                .checked(debug.persona == persona)
                                        },
                                    ),
                                )
                                .on_click({
                                    let store = store.clone();
                                    move |checks: &Vec<bool>, _, cx| {
                                        const PERSONAS: [MockPersona; 3] = [
                                            MockPersona::Owner,
                                            MockPersona::Admin,
                                            MockPersona::Member,
                                        ];
                                        if let Some(idx) = checks.iter().position(|&c| c)
                                            && let Some(&persona) = PERSONAS.get(idx)
                                        {
                                            with_store(&store, cx, |s, cx| {
                                                s.run_debug(
                                                    |d, sid| d.set_persona(sid, persona),
                                                    cx,
                                                );
                                            });
                                        }
                                    }
                                }),
                        ),
                )
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("app.debug.language")),
                        )
                        .child(
                            ToggleGroup::new("dbg-lang-group")
                                .outline()
                                .segmented()
                                .single()
                                .small()
                                .w_full()
                                .children(AppLocale::all().into_iter().enumerate().map(
                                    |(idx, loc)| {
                                        let label = match loc {
                                            AppLocale::En => t!("app.personal_settings.lang_en"),
                                            AppLocale::ZhCn => {
                                                t!("app.personal_settings.lang_zh_cn")
                                            }
                                        };
                                        Toggle::new(("dbg-lang", idx))
                                            .flex_1()
                                            .label(label)
                                            .checked(locale == loc)
                                    },
                                ))
                                .on_click({
                                    let store = store.clone();
                                    move |checks: &Vec<bool>, _, cx| {
                                        let locales = AppLocale::all();
                                        if let Some(idx) = checks.iter().position(|&c| c)
                                            && let Some(&loc) = locales.get(idx)
                                        {
                                            with_store(&store, cx, |s, cx| s.set_locale(loc, cx));
                                        }
                                    }
                                }),
                        ),
                )
                .child(
                    v_flex()
                        .gap_2()
                        .pt_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("app.debug.loading_sim")),
                        )
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!("app.debug.network_latency")),
                                )
                                .child(
                                    ToggleGroup::new("dbg-latency-group")
                                        .outline()
                                        .segmented()
                                        .single()
                                        .small()
                                        .w_full()
                                        .children(
                                            [
                                                (0_u64, t!("app.debug.latency_off").to_string()),
                                                (600_u64, "600ms".to_string()),
                                                (1500_u64, "1.5s".to_string()),
                                            ]
                                            .into_iter()
                                            .enumerate()
                                            .map(
                                                |(idx, (ms, label))| {
                                                    Toggle::new(("dbg-latency", idx))
                                                        .flex_1()
                                                        .label(label)
                                                        .checked(latency_ms == ms)
                                                },
                                            ),
                                        )
                                        .on_click({
                                            let store = store.clone();
                                            move |checks: &Vec<bool>, _, cx| {
                                                const PRESETS: [u64; 3] = [0, 600, 1500];
                                                if let Some(idx) = checks.iter().position(|&c| c)
                                                    && let Some(&ms) = PRESETS.get(idx)
                                                {
                                                    with_store(&store, cx, |s, cx| {
                                                        s.set_simulated_latency_ms(ms, cx);
                                                    });
                                                }
                                            }
                                        }),
                                ),
                        )
                        .child(store_switch(
                            "dbg-preview-skeleton",
                            t!("app.debug.preview_skeleton").into(),
                            preview_skeleton,
                            store,
                            |s, cx| s.toggle_preview_workspace_skeleton(cx),
                        ))
                        .child(store_switch(
                            "dbg-preview-voice-val",
                            t!("app.debug.preview_voice_validating").into(),
                            preview_voice_validating,
                            store,
                            |s, cx| s.toggle_preview_voice_validating(cx),
                        )),
                )
                .child(
                    v_flex()
                        .gap_2()
                        .pt_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("app.debug.voice_sim")),
                        )
                        .child(debug_switch(
                            "dbg-speaking",
                            t!("app.debug.toggle_speaking").into(),
                            debug.speaking_pulse_enabled,
                            store,
                            |d, sid| d.toggle_speaking_pulse(sid),
                        ))
                        .child(debug_switch(
                            "dbg-remote-desk",
                            t!("app.debug.toggle_remote_desktop").into(),
                            debug.remote_desktop_audio_enabled,
                            store,
                            |d, sid| d.toggle_remote_desktop_audio(sid),
                        ))
                        .child(debug_switch(
                            "dbg-overload",
                            t!("app.debug.toggle_overload").into(),
                            debug.overload_enabled,
                            store,
                            |d, sid| d.toggle_overload(sid),
                        ))
                        .child(
                            Button::new("dbg-other-device")
                                .outline()
                                .small()
                                .w_full()
                                .label(t!("app.debug.simulate_other_device"))
                                .on_click({
                                    let store = store.clone();
                                    move |_, _, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.run_debug(
                                                |d, sid| d.simulate_other_device_voice(sid),
                                                cx,
                                            );
                                        });
                                    }
                                }),
                        ),
                )
                .child(
                    v_flex()
                        .gap_2()
                        .pt_2()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("app.debug.fault_injection")),
                        )
                        .child(debug_switch(
                            "dbg-syncing",
                            t!("app.debug.toggle_syncing").into(),
                            debug.syncing_banner_enabled,
                            store,
                            |d, sid| d.toggle_syncing_banner(sid),
                        ))
                        .child(debug_switch(
                            "dbg-412",
                            t!("app.debug.inject_412").into(),
                            debug.next_write_412_armed,
                            store,
                            |d, sid| d.arm_next_write_412(sid),
                        ))
                        .child(
                            Button::new("dbg-revoke-private")
                                .outline()
                                .small()
                                .w_full()
                                .label(t!("app.debug.revoke_private_channel"))
                                .on_click({
                                    let store = store.clone();
                                    move |_, window, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.debug_hot_revoke_private_channel(window, cx);
                                        });
                                    }
                                }),
                        )
                        .child(
                            Button::new("dbg-trigger-kicked")
                                .danger()
                                .outline()
                                .small()
                                .w_full()
                                .label(t!("app.debug.trigger_kicked"))
                                .on_click({
                                    let store = store.clone();
                                    move |_, _, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.run_debug(
                                                |d, sid| {
                                                    d.trigger_auth_revoked(
                                                        sid,
                                                        AuthRevokedReason::Kicked,
                                                    );
                                                },
                                                cx,
                                            );
                                        });
                                    }
                                }),
                        )
                        .child(
                            Button::new("dbg-trigger-banned")
                                .danger()
                                .outline()
                                .small()
                                .w_full()
                                .label(t!("app.debug.trigger_banned"))
                                .on_click({
                                    let store = store.clone();
                                    move |_, _, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.run_debug(
                                                |d, sid| {
                                                    d.trigger_auth_revoked(
                                                        sid,
                                                        AuthRevokedReason::Banned,
                                                    );
                                                },
                                                cx,
                                            );
                                        });
                                    }
                                }),
                        )
                        .child(
                            Button::new("dbg-trigger-close-dialog")
                                .outline()
                                .small()
                                .w_full()
                                .label(t!("app.debug.trigger_close_dialog"))
                                .on_click({
                                    let store = store.clone();
                                    move |_, window, cx| {
                                        open_close_confirm_dialog(&store, window, cx);
                                    }
                                }),
                        )
                        .child(
                            labeled_button(
                                "dbg-reset-all",
                                IconName::RefreshCw,
                                t!("app.debug.reset_fixtures"),
                                Size::Small,
                            )
                            .secondary()
                            .w_full()
                            .on_click({
                                let store = store.clone();
                                move |_, _, cx| {
                                    with_store(&store, cx, |s, cx| {
                                        s.reset_debug_fixtures(cx);
                                    });
                                }
                            }),
                        ),
                ),
        )
        .into_any_element()
}

// Renders a compact labeled switch row wired to an `AppStore` toggle method.
fn store_switch(
    id: &'static str,
    label: gpui_kit::SharedString,
    checked: bool,
    store: &Entity<AppStore>,
    action: fn(&mut AppStore, &mut gpui_kit::Context<AppStore>),
) -> impl IntoElement {
    let store = store.clone();
    h_flex()
        .justify_between()
        .items_center()
        .gap_2()
        .child(div().text_xs().child(label))
        .child(Switch::new(id).checked(checked).on_change(move |_, _, cx| {
            with_store(&store, cx, action);
        }))
}

// Renders a compact labeled switch row wired to a `DebugRuntime` callback.
fn debug_switch(
    id: &'static str,
    label: gpui_kit::SharedString,
    checked: bool,
    store: &Entity<AppStore>,
    action: fn(&dyn client_core::runtime::DebugRuntime, &str),
) -> impl IntoElement {
    let store = store.clone();
    h_flex()
        .justify_between()
        .items_center()
        .gap_2()
        .child(div().text_xs().child(label))
        .child(Switch::new(id).checked(checked).on_change(move |_, _, cx| {
            with_store(&store, cx, |s, cx| s.run_debug(action, cx));
        }))
}
