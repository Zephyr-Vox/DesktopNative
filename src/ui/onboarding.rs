//! Onboarding, server connection, security block, activation, and auth views.

use crate::app::{ActiveOverlay, AppStore, PendingOp, with_store};
use crate::i18n::AppLocale;
use crate::ui::components::{
    HoverButtonKind, IconLabel, hover_button, inline_notice, render_server_card_preview,
    secondary_tag, stacked_field, warning_tag,
};
use crate::ui::dialogs::{open_confirm_dialog, open_edit_server_dialog};
use crate::ui::tokens::{
    MODAL_WIDTH_LG, MODAL_WIDTH_SM, compact_card, field_label, modal_body_text, modal_card,
    modal_heading,
};
use client_core::model::{RegistrationMode, ServerCard, ServerConnectionState, ServerProfile};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Dedicated stateful view owning input entities for add-server, activation, and auth forms.
pub struct OnboardingView {
    store: Entity<AppStore>,
    add_manual_mode: bool,
    manual_tls: bool,
    card_url_input: Entity<InputState>,
    host_input: Entity<InputState>,
    port_input: Entity<InputState>,
    fp_input: Entity<InputState>,
    card_invite_input: Entity<InputState>,
    register_mode: bool,
    activation_code_input: Entity<InputState>,
    username_input: Entity<InputState>,
    password_input: Entity<InputState>,
    nickname_input: Entity<InputState>,
    invite_input: Entity<InputState>,
    last_invite_server_id: String,
    last_cleared_ready_server_id: Option<String>,
    last_locale: AppLocale,
    _subscriptions: Vec<Subscription>,
}

impl OnboardingView {
    /// Creates a new [`OnboardingView`] bound to `store`.
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = store.read(cx).locale();
        let store_sub = cx.observe(&store, |_, _, cx| cx.notify());
        let card_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.card_url_placeholder").to_string())
        });
        let host_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.host_placeholder").to_string())
        });
        let port_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.port_placeholder").to_string())
        });
        let fp_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.fingerprint_placeholder").to_string())
        });
        let card_invite_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.invite_placeholder").to_string())
        });
        let activation_code_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.activation_code_placeholder").to_string())
        });
        let username_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.username_placeholder").to_string())
        });
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.password_placeholder").to_string())
                .masked(true)
        });
        let nickname_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.nickname_placeholder").to_string())
        });
        let invite_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.invite_placeholder").to_string())
        });

        let mut subscriptions = vec![store_sub];
        for input in [
            &card_url_input,
            &host_input,
            &port_input,
            &fp_input,
            &card_invite_input,
        ] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && !this.store.read(cx).is_pending(&PendingOp::AddServer)
                    {
                        this.submit_add_server(window, cx);
                    }
                },
            ));
        }
        for input in [
            &activation_code_input,
            &username_input,
            &password_input,
            &nickname_input,
            &invite_input,
        ] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if !matches!(event, InputEvent::PressEnter { .. }) {
                        return;
                    }
                    let Some(profile) = this.store.read(cx).active_server().cloned() else {
                        return;
                    };
                    if profile.connection == ServerConnectionState::ActivationRequired {
                        if !this.store.read(cx).is_pending(&PendingOp::ActivateOwner) {
                            this.submit_activation(window, cx);
                        }
                    } else if !this.store.read(cx).is_pending(&PendingOp::AuthSubmit) {
                        this.submit_auth(&profile, window, cx);
                    }
                },
            ));
        }

        Self {
            store,
            add_manual_mode: false,
            manual_tls: true,
            card_url_input,
            host_input,
            port_input,
            fp_input,
            card_invite_input,
            register_mode: false,
            activation_code_input,
            username_input,
            password_input,
            nickname_input,
            invite_input,
            last_invite_server_id: String::new(),
            last_cleared_ready_server_id: None,
            last_locale: locale,
            _subscriptions: subscriptions,
        }
    }

    // Updates all form placeholders when the active UI locale changes.
    fn sync_localized_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.store.read(cx).locale();
        if locale == self.last_locale {
            return;
        }
        self.last_locale = locale;
        let updates: [(&Entity<InputState>, String); 10] = [
            (
                &self.card_url_input,
                t!("app.onboarding.card_url_placeholder").to_string(),
            ),
            (
                &self.host_input,
                t!("app.onboarding.host_placeholder").to_string(),
            ),
            (
                &self.port_input,
                t!("app.onboarding.port_placeholder").to_string(),
            ),
            (
                &self.fp_input,
                t!("app.onboarding.fingerprint_placeholder").to_string(),
            ),
            (
                &self.card_invite_input,
                t!("app.onboarding.invite_placeholder").to_string(),
            ),
            (
                &self.activation_code_input,
                t!("app.onboarding.activation_code_placeholder").to_string(),
            ),
            (
                &self.username_input,
                t!("app.onboarding.username_placeholder").to_string(),
            ),
            (
                &self.password_input,
                t!("app.onboarding.password_placeholder").to_string(),
            ),
            (
                &self.nickname_input,
                t!("app.onboarding.nickname_placeholder").to_string(),
            ),
            (
                &self.invite_input,
                t!("app.onboarding.invite_placeholder").to_string(),
            ),
        ];
        for (entity, placeholder) in updates {
            entity.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
    }

    // Syncs server-scoped onboarding inputs when switching servers and clears stale secrets once live.
    fn sync_server_inputs(
        &mut self,
        profile: &ServerProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.last_invite_server_id != profile.id {
            self.last_invite_server_id = profile.id.clone();
            self.last_cleared_ready_server_id = None;
            self.register_mode = false;
            for input in [
                &self.activation_code_input,
                &self.username_input,
                &self.password_input,
                &self.nickname_input,
            ] {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
            if let Some(invite) = &profile.card.invite {
                let invite = invite.clone();
                self.invite_input
                    .update(cx, |input, cx| input.set_value(invite, window, cx));
            } else {
                self.invite_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
        }

        if profile.connection == ServerConnectionState::Ready {
            if self.last_cleared_ready_server_id.as_deref() != Some(profile.id.as_str()) {
                self.last_cleared_ready_server_id = Some(profile.id.clone());
                self.password_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.activation_code_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
        } else {
            self.last_cleared_ready_server_id = None;
        }
    }

    // Submits first-owner activation for the active server.
    fn submit_activation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let code = self.activation_code_input.read(cx).value();
        let username = self.username_input.read(cx).value();
        let password = self.password_input.read(cx).value();
        let nickname = self.nickname_input.read(cx).value();
        let nick_opt = (!nickname.trim().is_empty()).then_some(nickname.as_ref());
        let store = self.store.clone();
        with_store(&store, cx, |s, cx| {
            s.activate_owner(&code, &username, &password, nick_opt, window, cx);
        });
    }

    // Submits Sign In or Register for `profile`.
    fn submit_auth(
        &mut self,
        profile: &ServerProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let registration_closed = profile.auth_status.registration_mode == RegistrationMode::Closed;
        let register_active = self.register_mode && !registration_closed;
        let username = self.username_input.read(cx).value();
        let password = self.password_input.read(cx).value();
        let store = self.store.clone();
        if register_active {
            let nick = self.nickname_input.read(cx).value();
            let invite = self.invite_input.read(cx).value();
            let nick_opt = (!nick.trim().is_empty()).then_some(nick.as_ref());
            let inv_opt = (!invite.trim().is_empty()).then_some(invite.as_ref());
            with_store(&store, cx, |s, cx| {
                s.register(&username, &password, nick_opt, inv_opt, window, cx);
            });
        } else {
            with_store(&store, cx, |s, cx| {
                s.login(&username, &password, window, cx);
            });
        }
    }

    // Renders the centered Add Server card supporting ServerCard paste or manual input.
    fn render_add_server(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.store.read(cx).is_pending(&PendingOp::AddServer);
        let can_cancel = !self.store.read(cx).servers().is_empty()
            && self.store.read(cx).active_overlay() == ActiveOverlay::AddServer;
        let parsed_preview = if !self.add_manual_mode {
            let raw = self.card_url_input.read(cx).value();
            if raw.trim().is_empty() {
                None
            } else {
                Some(ServerCard::parse(&raw))
            }
        } else {
            None
        };

        modal_card(MODAL_WIDTH_SM, cx)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(modal_heading(t!("app.onboarding.add_server_title")))
                    .when(can_cancel, |row| {
                        let store = self.store.clone();
                        row.child(
                            hover_button("add-server-close", HoverButtonKind::Ghost, move |btn| {
                                btn.xsmall().icon(Icon::new(IconName::X)).on_click(
                                    move |_, _, cx| {
                                        with_store(&store, cx, |s, cx| {
                                            s.set_overlay(ActiveOverlay::None, cx);
                                        });
                                    },
                                )
                            })
                            .disabled(busy),
                        )
                    }),
            )
            .child(
                TabBar::new("add-server-mode-tabs")
                    .segmented()
                    .selected_index(if self.add_manual_mode { 1 } else { 0 })
                    .on_click(cx.listener(move |this, idx, _, cx| {
                        if busy {
                            return;
                        }
                        this.add_manual_mode = *idx == 1;
                        cx.notify();
                    }))
                    .child(Tab::new().label(t!("app.onboarding.mode_card")))
                    .child(Tab::new().label(t!("app.onboarding.mode_manual"))),
            )
            .when(!self.add_manual_mode, |this| {
                this.child(stacked_field(
                    t!("app.onboarding.card_url_label"),
                    Input::new(&self.card_url_input)
                        .cleanable(true)
                        .disabled(busy),
                ))
                .when_some(parsed_preview, |card, result| {
                    card.child(render_server_card_preview(result, cx))
                })
            })
            .when(self.add_manual_mode, |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_2()
                                .child(field_label(t!("app.onboarding.host_label")))
                                .child(Input::new(&self.host_input).disabled(busy)),
                        )
                        .child(
                            v_flex()
                                .w(px(100.))
                                .gap_2()
                                .child(field_label(t!("app.onboarding.port_label")))
                                .child(Input::new(&self.port_input).disabled(busy)),
                        ),
                )
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(field_label(t!("app.onboarding.tls_label")))
                        .child(
                            Switch::new("manual-tls-switch")
                                .checked(self.manual_tls)
                                .disabled(busy)
                                .on_change(cx.listener(|this, checked, _, cx| {
                                    this.manual_tls = *checked;
                                    cx.notify();
                                })),
                        ),
                )
                .when(self.manual_tls, |box_el| {
                    box_el.child(stacked_field(
                        t!("app.onboarding.fingerprint_label"),
                        Input::new(&self.fp_input).disabled(busy),
                    ))
                })
                .when(!self.manual_tls, |box_el| {
                    box_el.child(inline_notice(
                        IconName::TriangleAlert,
                        cx.theme().warning,
                        t!("app.onboarding.plaintext_warning"),
                    ))
                })
                .child(stacked_field(
                    t!("app.onboarding.invite_optional_label"),
                    Input::new(&self.card_invite_input).disabled(busy),
                ))
            })
            .child({
                let on_submit = cx.listener(|this, _, window, cx| {
                    this.submit_add_server(window, cx);
                });
                h_flex()
                    .justify_end()
                    .gap_2()
                    .when(can_cancel, |row| {
                        let store = self.store.clone();
                        row.child(
                            hover_button(
                                "add-server-cancel",
                                HoverButtonKind::Outline,
                                move |btn| {
                                    btn.label(t!("app.common.cancel"))
                                        .on_click(move |_, _, cx| {
                                            with_store(&store, cx, |s, cx| {
                                                s.set_overlay(ActiveOverlay::None, cx);
                                            });
                                        })
                                },
                            )
                            .disabled(busy),
                        )
                    })
                    .child(
                        hover_button("add-server-submit", HoverButtonKind::Primary, move |btn| {
                            btn.label(t!("app.onboarding.connect")).on_click(on_submit)
                        })
                        .loading(busy),
                    )
            })
    }

    // Validates and submits either the ServerCard URL or manual connection inputs.
    fn submit_add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let card = if !self.add_manual_mode {
            let raw = self.card_url_input.read(cx).value();
            ServerCard::parse(&raw).ok()
        } else {
            let host = self.host_input.read(cx).value().trim().to_string();
            let port = self.port_input.read(cx).value().trim().parse::<u16>().ok();
            let invite = {
                let v = self.card_invite_input.read(cx).value().trim().to_string();
                (!v.is_empty()).then_some(v)
            };
            let fp = if self.manual_tls {
                client_core::model::server_card::normalize_fingerprint(
                    &self.fp_input.read(cx).value(),
                )
                .ok()
            } else {
                None
            };
            match (host.is_empty(), port, self.manual_tls, fp) {
                (false, Some(p), true, Some(fingerprint)) if p > 0 => Some(ServerCard {
                    tls: true,
                    host,
                    port: p,
                    fingerprint: Some(fingerprint),
                    invite,
                }),
                (false, Some(p), false, None) if p > 0 => Some(ServerCard {
                    tls: false,
                    host,
                    port: p,
                    fingerprint: None,
                    invite,
                }),
                _ => None,
            }
        };

        let Some(card) = card else {
            use gpui_kit::component::{WindowExt as _, notification::Notification};
            window.push_notification(Notification::error(t!("app.error.invalid_input")), cx);
            return;
        };

        let store = self.store.clone();
        with_store(&store, cx, |s, cx| {
            s.add_server(card, window, cx);
        });
    }

    // Renders shared Edit Connection and Remove Server recovery buttons for blocked server states.
    fn render_recovery_actions(
        &self,
        id_prefix: &'static str,
        profile: &ServerProfile,
        other_busy: bool,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let removing = self
            .store
            .read(cx)
            .is_pending(&PendingOp::RemoveServer(profile.id.clone()));
        let profile_for_edit = profile.clone();
        let server_id_for_remove = profile.id.clone();
        let display_name_for_remove = profile.display_name.clone();

        h_flex()
            .w_full()
            .gap_2()
            .child(
                hover_button((id_prefix, 1_u64), HoverButtonKind::Outline, {
                    let store = self.store.clone();
                    move |btn| {
                        btn.flex_1()
                            .label(t!("app.server_menu.edit_connection"))
                            .on_click(move |_, window, cx| {
                                open_edit_server_dialog(
                                    store.clone(),
                                    profile_for_edit.clone(),
                                    window,
                                    cx,
                                );
                            })
                    }
                })
                .disabled(other_busy || removing),
            )
            .child(
                hover_button((id_prefix, 2_u64), HoverButtonKind::DangerOutline, {
                    let store = self.store.clone();
                    move |btn| {
                        btn.label(t!("app.server_menu.remove_server")).on_click(
                            move |_, window, cx| {
                                let sid = server_id_for_remove.clone();
                                let store_confirm = store.clone();
                                open_confirm_dialog(
                                    store.clone(),
                                    PendingOp::RemoveServer(sid.clone()),
                                    id_prefix,
                                    t!("app.confirm.remove_server_title"),
                                    Some(display_name_for_remove.clone().into()),
                                    t!("app.confirm.remove_server_desc"),
                                    t!("app.server_menu.remove_server"),
                                    move |window, cx| {
                                        let sid = sid.clone();
                                        with_store(&store_confirm, cx, |s, cx| {
                                            s.remove_server(sid, true, window, cx);
                                        });
                                    },
                                    window,
                                    cx,
                                );
                            },
                        )
                    }
                })
                .loading(removing)
                .disabled(other_busy),
            )
    }

    // Renders the hard-blocking TLS SPKI fingerprint mismatch security screen.
    fn render_fingerprint_mismatch(
        &self,
        profile: &ServerProfile,
        expected: &str,
        received: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let trusting = self
            .store
            .read(cx)
            .is_pending(&PendingOp::AcceptFingerprint);
        let removing = self
            .store
            .read(cx)
            .is_pending(&PendingOp::RemoveServer(profile.id.clone()));

        modal_card(MODAL_WIDTH_LG, cx)
            .border_color(cx.theme().danger)
            .child(
                IconLabel::new(
                    IconName::ShieldAlert,
                    t!("app.onboarding.fingerprint_mismatch_title"),
                )
                .large()
                .color(cx.theme().danger)
                .font_semibold()
                .no_truncate(),
            )
            .child(modal_body_text(
                t!("app.onboarding.fingerprint_mismatch_desc"),
                cx,
            ))
            .child(
                compact_card(cx)
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("app.onboarding.expected_fp")),
                            )
                            .child(div().text_xs().child(expected.to_string())),
                    )
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("app.onboarding.received_fp")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().danger)
                                    .child(received.to_string()),
                            ),
                    ),
            )
            .child(
                hover_button("fp-replace-trust", HoverButtonKind::Danger, {
                    let store = self.store.clone();
                    move |btn| {
                        btn.w_full()
                            .label(t!("app.onboarding.replace_trust"))
                            .on_click(move |_, window, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.accept_presented_fingerprint(window, cx);
                                });
                            })
                    }
                })
                .loading(trusting)
                .disabled(removing),
            )
            .child(self.render_recovery_actions("fp-mismatch-recovery", profile, trusting, cx))
    }

    // Renders the blocking protocol version mismatch screen with edit/remove recovery actions.
    fn render_protocol_mismatch(
        &self,
        profile: &ServerProfile,
        server_version: u32,
        cx: &App,
    ) -> impl IntoElement {
        modal_card(MODAL_WIDTH_SM, cx)
            .border_color(cx.theme().danger)
            .child(
                IconLabel::new(
                    IconName::CircleX,
                    t!("app.onboarding.protocol_mismatch_title"),
                )
                .large()
                .icon_color(cx.theme().danger)
                .font_semibold()
                .no_truncate(),
            )
            .child(modal_body_text(
                t!(
                    "app.onboarding.protocol_mismatch_desc",
                    version = server_version
                ),
                cx,
            ))
            .child(self.render_recovery_actions("proto-mismatch-recovery", profile, false, cx))
    }

    // Renders the offline server recovery card with Retry, Edit Connection, and Remove Server actions.
    fn render_offline(
        &self,
        profile: &ServerProfile,
        reason: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let reconnecting = self
            .store
            .read(cx)
            .is_pending(&PendingOp::ReconnectServer(profile.id.clone()));
        let removing = self
            .store
            .read(cx)
            .is_pending(&PendingOp::RemoveServer(profile.id.clone()));
        let endpoint = format!("{}:{}", profile.card.host, profile.card.port);
        let detail = match reason.trim() {
            "" => t!("app.onboarding.offline_desc").to_string(),
            "connection_replaced" => t!("app.onboarding.offline_reason_replaced").to_string(),
            "tls_invalid_certificate" => {
                t!("app.onboarding.offline_reason_tls_invalid").to_string()
            }
            "session_limit_exceeded" => {
                t!("app.onboarding.offline_reason_session_limit").to_string()
            }
            other => format!("{} ({other})", t!("app.onboarding.offline_desc")),
        };

        modal_card(MODAL_WIDTH_SM, cx)
            .border_color(cx.theme().warning)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        IconLabel::new(IconName::TriangleAlert, t!("app.onboarding.offline_title"))
                            .large()
                            .icon_color(cx.theme().warning)
                            .font_semibold()
                            .no_truncate(),
                    )
                    .child(secondary_tag(profile.display_name.clone()).flex_shrink_0()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(endpoint),
            )
            .child(modal_body_text(detail, cx))
            .child(
                hover_button("offline-retry-btn", HoverButtonKind::Primary, {
                    let store = self.store.clone();
                    move |btn| {
                        btn.w_full()
                            .label(t!("app.onboarding.retry_connection"))
                            .on_click(move |_, window, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.reconnect_active_server(window, cx);
                                });
                            })
                    }
                })
                .loading(reconnecting)
                .disabled(removing),
            )
            .child(self.render_recovery_actions("offline-remove-srv", profile, reconnecting, cx))
    }

    // Renders an interactive recovery card when cold-start sync drops into background reconnecting
    // before any server snapshot has been received.
    fn render_reconnecting(
        &self,
        profile: &ServerProfile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let reconnecting = self
            .store
            .read(cx)
            .is_pending(&PendingOp::ReconnectServer(profile.id.clone()));
        let removing = self
            .store
            .read(cx)
            .is_pending(&PendingOp::RemoveServer(profile.id.clone()));
        let endpoint = format!("{}:{}", profile.card.host, profile.card.port);

        modal_card(MODAL_WIDTH_SM, cx)
            .border_color(cx.theme().warning)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(Spinner::new().small().color(cx.theme().warning))
                            .child(modal_heading(t!("app.onboarding.reconnecting_title"))),
                    )
                    .child(secondary_tag(profile.display_name.clone()).flex_shrink_0()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(endpoint),
            )
            .child(modal_body_text(t!("app.onboarding.reconnecting_desc"), cx))
            .child(
                hover_button("reconnecting-retry-btn", HoverButtonKind::Primary, {
                    let store = self.store.clone();
                    move |btn| {
                        btn.w_full()
                            .label(t!("app.onboarding.retry_connection"))
                            .on_click(move |_, window, cx| {
                                with_store(&store, cx, |s, cx| {
                                    s.reconnect_active_server(window, cx);
                                });
                            })
                    }
                })
                .loading(reconnecting)
                .disabled(removing),
            )
            .child(self.render_recovery_actions(
                "reconnecting-remove-srv",
                profile,
                reconnecting,
                cx,
            ))
    }

    // Renders the first-owner activation form when `activation_required == true`.
    fn render_activation(
        &mut self,
        profile: &ServerProfile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.store.read(cx).is_pending(&PendingOp::ActivateOwner);
        modal_card(MODAL_WIDTH_SM, cx)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(modal_heading(t!("app.onboarding.activate_title")))
                    .child(warning_tag(profile.display_name.clone())),
            )
            .child(stacked_field(
                t!("app.onboarding.activation_code_label"),
                Input::new(&self.activation_code_input).disabled(busy),
            ))
            .child(stacked_field(
                t!("app.onboarding.username_label"),
                Input::new(&self.username_input).disabled(busy),
            ))
            .child(stacked_field(
                t!("app.onboarding.password_label"),
                Input::new(&self.password_input)
                    .mask_toggle()
                    .disabled(busy),
            ))
            .child(stacked_field(
                t!("app.onboarding.nickname_label"),
                Input::new(&self.nickname_input).disabled(busy),
            ))
            .child({
                let on_submit = cx.listener(|this, _, window, cx| {
                    this.submit_activation(window, cx);
                });
                hover_button(
                    "activate-owner-submit",
                    HoverButtonKind::Primary,
                    move |btn| {
                        btn.w_full()
                            .label(t!("app.onboarding.activate_submit"))
                            .on_click(on_submit)
                    },
                )
                .loading(busy)
            })
    }

    // Renders the Sign In / Register card adapting to open vs invite registration mode.
    fn render_auth_card(
        &mut self,
        profile: &ServerProfile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let invite_required = profile.auth_status.registration_mode == RegistrationMode::Invite;
        let registration_closed = profile.auth_status.registration_mode == RegistrationMode::Closed;
        let register_active = self.register_mode && !registration_closed;
        let busy = self.store.read(cx).is_pending(&PendingOp::AuthSubmit);

        modal_card(MODAL_WIDTH_SM, cx)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        modal_heading(profile.display_name.clone())
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        secondary_tag(match profile.auth_status.registration_mode {
                            RegistrationMode::Invite => t!("app.onboarding.registration_invite"),
                            RegistrationMode::Open => t!("app.onboarding.registration_open"),
                            RegistrationMode::Closed => t!("app.onboarding.registration_closed"),
                        })
                        .flex_shrink_0(),
                    ),
            )
            .when(!profile.card.tls, |this| {
                this.child(inline_notice(
                    IconName::TriangleAlert,
                    cx.theme().warning,
                    t!("app.onboarding.plaintext_warning"),
                ))
            })
            .when(!registration_closed, |this| {
                this.child(
                    TabBar::new("auth-mode-tabs")
                        .segmented()
                        .selected_index(if register_active { 1 } else { 0 })
                        .on_click(cx.listener(move |this, idx, _, cx| {
                            if busy {
                                return;
                            }
                            this.register_mode = *idx == 1;
                            cx.notify();
                        }))
                        .child(Tab::new().label(t!("app.onboarding.login_tab")))
                        .child(Tab::new().label(t!("app.onboarding.register_tab"))),
                )
            })
            .child(stacked_field(
                t!("app.onboarding.username_label"),
                Input::new(&self.username_input).disabled(busy),
            ))
            .child(stacked_field(
                t!("app.onboarding.password_label"),
                Input::new(&self.password_input)
                    .mask_toggle()
                    .disabled(busy),
            ))
            .when(register_active, |this| {
                this.child(stacked_field(
                    t!("app.onboarding.nickname_label"),
                    Input::new(&self.nickname_input).disabled(busy),
                ))
                .when(invite_required, |form| {
                    form.child(stacked_field(
                        t!("app.onboarding.invite_code_label"),
                        Input::new(&self.invite_input).disabled(busy),
                    ))
                })
            })
            .child({
                let profile = profile.clone();
                let on_submit = cx.listener(move |this, _, window, cx| {
                    this.submit_auth(&profile, window, cx);
                });
                hover_button("auth-submit", HoverButtonKind::Primary, move |btn| {
                    btn.w_full()
                        .label(if register_active {
                            t!("app.onboarding.register_submit")
                        } else {
                            t!("app.onboarding.sign_in")
                        })
                        .on_click(on_submit)
                })
                .loading(busy)
            })
    }
}

impl Render for OnboardingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_localized_placeholders(window, cx);
        let overlay = self.store.read(cx).active_overlay();
        let active_profile = self.store.read(cx).active_server().cloned();

        let card = if overlay == ActiveOverlay::AddServer {
            self.render_add_server(cx).into_any_element()
        } else if let Some(profile) = active_profile {
            self.sync_server_inputs(&profile, window, cx);
            match &profile.connection {
                ServerConnectionState::FingerprintMismatch { expected, received } => self
                    .render_fingerprint_mismatch(&profile, expected, received, cx)
                    .into_any_element(),
                ServerConnectionState::ProtocolMismatch { server_version } => self
                    .render_protocol_mismatch(&profile, *server_version, cx)
                    .into_any_element(),
                ServerConnectionState::Offline { reason } => {
                    self.render_offline(&profile, reason, cx).into_any_element()
                }
                ServerConnectionState::Reconnecting => {
                    self.render_reconnecting(&profile, cx).into_any_element()
                }
                ServerConnectionState::ActivationRequired => {
                    self.render_activation(&profile, cx).into_any_element()
                }
                _ => self.render_auth_card(&profile, cx).into_any_element(),
            }
        } else {
            self.render_add_server(cx).into_any_element()
        };

        div()
            .flex_1()
            .h_full()
            .p_4()
            .flex()
            .items_center()
            .justify_center()
            .bg(cx.theme().background)
            .child(card)
    }
}
