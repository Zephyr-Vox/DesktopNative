//! Onboarding, server connection, security block, activation, and auth views.

use crate::app::{ActiveOverlay, AppStore, PendingOp, with_store};
use crate::i18n::AppLocale;
use crate::ui::components::{
    HoverButtonKind, hover_button, hover_labeled_button, inline_notice, render_server_card_preview,
    secondary_tag, stacked_field, user_avatar, warning_tag,
};
use crate::ui::dialogs::{open_confirm_dialog, open_edit_server_dialog};
use crate::ui::tokens::{
    MODAL_WIDTH_LG, MODAL_WIDTH_SM, compact_card, field_label, modal_body_text, modal_card,
    modal_heading, modal_icon_heading, stage_surface_bg, ui_px, ui_rem,
};
use client_core::model::{
    DEFAULT_PLAIN_PORT, DEFAULT_TLS_PORT, RegistrationMode, ServerCard, ServerConnectionState,
    ServerProfile, is_valid_server_id, normalize_fingerprint,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size, StyledExt as _, h_flex,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
    spinner::Spinner,
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _,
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
    server_id_input: Entity<InputState>,
    card_invite_input: Entity<InputState>,
    local_auth_tab: bool,
    register_mode: bool,
    zp_invite_expanded: bool,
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
        let server_id_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.onboarding.server_id_placeholder").to_string())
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
            &server_id_input,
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
                    let use_local = this.is_local_auth_active(&profile);
                    if profile.connection == ServerConnectionState::ActivationRequired {
                        if !this.store.read(cx).is_pending(&PendingOp::ActivateOwner) {
                            if use_local {
                                this.submit_activation(window, cx);
                            } else {
                                this.submit_activation_zephyrpass(window, cx);
                            }
                        }
                    } else if !this.store.read(cx).is_pending(&PendingOp::AuthSubmit) {
                        if use_local {
                            this.submit_auth(&profile, window, cx);
                        } else {
                            this.submit_zephyrpass_login(window, cx);
                        }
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
            server_id_input,
            card_invite_input,
            local_auth_tab: false,
            register_mode: false,
            zp_invite_expanded: false,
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
        let updates: [(&Entity<InputState>, String); 11] = [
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
                &self.server_id_input,
                t!("app.onboarding.server_id_placeholder").to_string(),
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
            self.local_auth_tab = false;
            self.register_mode = false;
            self.zp_invite_expanded = profile.card.invite.is_some();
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

    // Submits first-owner activation with local credentials for the active server.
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

    // Submits first-owner activation using the signed-in ZephyrPass session.
    fn submit_activation_zephyrpass(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let code = self.activation_code_input.read(cx).value();
        let store = self.store.clone();
        with_store(&store, cx, |s, cx| {
            s.activate_owner_with_zephyrpass(&code, window, cx);
        });
    }

    // Submits federated ZephyrPass login/join for the active server.
    fn submit_zephyrpass_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let invite = self.invite_input.read(cx).value();
        let inv_opt = (!invite.trim().is_empty()).then_some(invite.as_ref());
        let store = self.store.clone();
        with_store(&store, cx, |s, cx| {
            s.login_with_zephyrpass(inv_opt, window, cx);
        });
    }

    // Submits Sign In or Register for `profile`.
    fn submit_auth(
        &mut self,
        profile: &ServerProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let registration_closed =
            profile.auth_status.registration_mode == RegistrationMode::Disabled;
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
        let can_cancel = self.store.read(cx).active_overlay() == ActiveOverlay::AddServer;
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
                                btn.xsmall().size_7().icon(Icon::new(IconName::X)).on_click(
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
                                .w(ui_rem(100.))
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
                        t!("app.onboarding.fingerprint_optional_label"),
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
                    t!("app.onboarding.server_id_optional_label"),
                    Input::new(&self.server_id_input).disabled(busy),
                ))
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
            let port_raw = self.port_input.read(cx).value();
            let port_trimmed = port_raw.trim();
            let port = if port_trimmed.is_empty() {
                Some(if self.manual_tls {
                    DEFAULT_TLS_PORT
                } else {
                    DEFAULT_PLAIN_PORT
                })
            } else {
                port_trimmed.parse::<u16>().ok().filter(|&p| p > 0)
            };
            let invite = {
                let v = self.card_invite_input.read(cx).value().trim().to_string();
                (!v.is_empty()).then_some(v)
            };
            let server_id = {
                let v = self.server_id_input.read(cx).value().trim().to_string();
                if v.is_empty() {
                    Ok(None)
                } else if is_valid_server_id(&v) {
                    Ok(Some(v))
                } else {
                    Err(())
                }
            };
            let fp = if self.manual_tls {
                let raw_fp = self.fp_input.read(cx).value();
                if raw_fp.trim().is_empty() {
                    Ok(None)
                } else {
                    normalize_fingerprint(&raw_fp).map(Some).map_err(|_| ())
                }
            } else {
                Ok(None)
            };
            match (host.is_empty(), port, server_id, fp) {
                (false, Some(p), Ok(server_id), Ok(fingerprint)) => Some(ServerCard {
                    tls: self.manual_tls,
                    host,
                    port: p,
                    base_path: String::new(),
                    fingerprint,
                    server_id,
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
            .child(modal_icon_heading(
                IconName::ShieldAlert,
                t!("app.onboarding.fingerprint_mismatch_title"),
                cx.theme().danger,
                cx.theme().danger,
            ))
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
            .child(modal_icon_heading(
                IconName::CircleX,
                t!("app.onboarding.protocol_mismatch_title"),
                cx.theme().danger,
                cx.theme().foreground,
            ))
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
                    .child(modal_icon_heading(
                        IconName::TriangleAlert,
                        t!("app.onboarding.offline_title"),
                        cx.theme().warning,
                        cx.theme().foreground,
                    ))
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

    // Renders the reusable ZephyrPass OAuth2 sign-in / continue block for activation & auth screens.
    fn render_zephyrpass_block(
        &mut self,
        profile: &ServerProfile,
        is_activation: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let Some(zp) = profile.auth_status.zephyrpass.clone() else {
            return div().into_any_element();
        };
        let store_ref = self.store.read(cx);
        let issuer = zp.issuer.trim().trim_end_matches('/').to_owned();
        let session = store_ref.zephyrpass_session_for(&issuer).cloned();
        let browser_waiting = store_ref.is_pending(&PendingOp::ZephyrPassLogin(issuer.clone()));
        let zp_logging_out = store_ref.is_pending(&PendingOp::ZephyrPassLogout(issuer.clone()));
        let action_busy = if is_activation {
            store_ref.is_pending(&PendingOp::ActivateOwner)
        } else {
            store_ref.is_pending(&PendingOp::AuthSubmit)
        };
        let invite_needed = !is_activation && store_ref.zephyrpass_invite_needed_for(&profile.id);
        let invite_only = profile.auth_status.registration_mode == RegistrationMode::InviteOnly;
        let show_invite_input =
            !is_activation && (invite_needed || (invite_only && self.zp_invite_expanded));

        if browser_waiting {
            let issuer_cancel = issuer.clone();
            let store = self.store.clone();
            return compact_card(cx)
                .gap_3()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(Spinner::new().small().color(cx.theme().primary))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .child(t!("app.onboarding.zephyrpass_waiting_browser")),
                        ),
                )
                .child(hover_button(
                    "zp-cancel-login",
                    HoverButtonKind::Outline,
                    move |btn| {
                        btn.w_full()
                            .small()
                            .label(t!("app.common.cancel"))
                            .on_click(move |_, _, cx| {
                                let iss = issuer_cancel.clone();
                                with_store(&store, cx, |s, cx| {
                                    s.cancel_zephyrpass_login(&iss, cx);
                                });
                            })
                    },
                ))
                .into_any_element();
        }

        if let Some(session) = session {
            let issuer_logout = issuer.clone();
            let issuer_reauth = issuer.clone();
            let store_logout = self.store.clone();
            let store_reauth = self.store.clone();
            let missing_scope = !session.has_services_scope;
            let zp_avatar =
                store_ref.zephyrpass_avatar_source(session.profile.avatar_url.as_deref());

            return v_flex()
                .w_full()
                .gap_3()
                .child(
                    compact_card(cx).gap_2().child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_3()
                                    .child(user_avatar(
                                        &session.profile.nickname,
                                        zp_avatar,
                                        Size::Size(ui_px(40., cx)),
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
                                                    .child(session.profile.nickname.clone()),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .line_height(ui_rem(16.))
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(format!(
                                                        "@{}",
                                                        session.profile.username
                                                    )),
                                            ),
                                    ),
                            )
                            .child(
                                hover_button(
                                    "zp-sign-out-inline",
                                    HoverButtonKind::Ghost,
                                    move |btn| {
                                        btn.xsmall()
                                            .label(t!("app.onboarding.zephyrpass_switch_account"))
                                            .on_click(move |_, window, cx| {
                                                let iss = issuer_logout.clone();
                                                with_store(&store_logout, cx, |s, cx| {
                                                    s.logout_zephyrpass(iss, window, cx);
                                                });
                                            })
                                    },
                                )
                                .loading(zp_logging_out)
                                .disabled(action_busy),
                            ),
                    ),
                )
                .when(missing_scope, |col| {
                    col.child(inline_notice(
                        IconName::TriangleAlert,
                        cx.theme().warning,
                        t!("app.error.zephyrpass_insufficient_scope"),
                    ))
                    .child(hover_labeled_button(
                        "zp-reauthorize",
                        HoverButtonKind::Primary,
                        IconName::KeyRound,
                        t!("app.onboarding.zephyrpass_reauthorize"),
                        Size::Medium,
                        false,
                        move |btn| {
                            btn.w_full().on_click(move |_, window, cx| {
                                let iss = issuer_reauth.clone();
                                with_store(&store_reauth, cx, |s, cx| {
                                    s.start_zephyrpass_login(iss, window, cx);
                                });
                            })
                        },
                    ))
                })
                .when(!missing_scope, |col| {
                    col.when(show_invite_input, |col| {
                        col.child(stacked_field(
                            t!("app.onboarding.invite_code_label"),
                            Input::new(&self.invite_input).disabled(action_busy),
                        ))
                    })
                    .when(!is_activation && invite_only && !show_invite_input, |col| {
                        let on_expand = cx.listener(|this, _, _, cx| {
                            this.zp_invite_expanded = true;
                            cx.notify();
                        });
                        col.child(
                            h_flex().justify_end().child(
                                hover_button(
                                    "zp-toggle-invite",
                                    HoverButtonKind::Ghost,
                                    move |btn| {
                                        btn.xsmall()
                                            .label(t!("app.onboarding.zephyrpass_enter_invite"))
                                            .on_click(on_expand)
                                    },
                                )
                                .disabled(action_busy),
                            ),
                        )
                    })
                    .child({
                        let on_submit = cx.listener(move |this, _, window, cx| {
                            if is_activation {
                                this.submit_activation_zephyrpass(window, cx);
                            } else {
                                this.submit_zephyrpass_login(window, cx);
                            }
                        });
                        let label = if is_activation {
                            t!("app.onboarding.activate_with_zephyrpass")
                        } else {
                            t!("app.onboarding.continue_with_zephyrpass")
                        };
                        hover_labeled_button(
                            if is_activation {
                                "activate-zp-submit"
                            } else {
                                "auth-zp-submit"
                            },
                            HoverButtonKind::Primary,
                            IconName::KeyRound,
                            label,
                            Size::Medium,
                            action_busy,
                            move |btn| btn.w_full().on_click(on_submit),
                        )
                        .disabled(zp_logging_out)
                    })
                })
                .into_any_element();
        }

        let issuer_start = issuer.clone();
        let store = self.store.clone();
        hover_labeled_button(
            "zp-start-browser-login",
            HoverButtonKind::Primary,
            IconName::KeyRound,
            t!("app.onboarding.sign_in_with_zephyrpass"),
            Size::Medium,
            false,
            move |btn| {
                btn.w_full().on_click(move |_, window, cx| {
                    let iss = issuer_start.clone();
                    with_store(&store, cx, |s, cx| {
                        s.start_zephyrpass_login(iss, window, cx);
                    });
                })
            },
        )
        .disabled(action_busy || zp_logging_out)
        .into_any_element()
    }

    // Resolves whether the local-account form is active for `profile`.
    fn is_local_auth_active(&self, profile: &ServerProfile) -> bool {
        let allows_zp = profile.auth_status.mode.allows_zephyrpass()
            && profile.auth_status.zephyrpass.is_some();
        let allows_local = profile.auth_status.mode.allows_local();
        match (allows_zp, allows_local) {
            (true, true) => self.local_auth_tab,
            (false, true) => true,
            _ => false,
        }
    }

    // Renders the segmented ZephyrPass / Local Account switcher in Hybrid mode.
    fn render_auth_provider_tabs(
        &self,
        id: &'static str,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        TabBar::new(id)
            .segmented()
            .selected_index(if self.local_auth_tab { 1 } else { 0 })
            .on_click(cx.listener(move |this, idx, _, cx| {
                if busy {
                    return;
                }
                this.local_auth_tab = *idx == 1;
                cx.notify();
            }))
            .child(Tab::new().label(t!("app.onboarding.zephyrpass_brand")))
            .child(Tab::new().label(t!("app.onboarding.local_account_tab")))
    }

    // Renders the first-owner activation form when `activation_required == true`.
    fn render_activation(
        &mut self,
        profile: &ServerProfile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.store.read(cx).is_pending(&PendingOp::ActivateOwner);
        let allows_zp = profile.auth_status.mode.allows_zephyrpass()
            && profile.auth_status.zephyrpass.is_some();
        let allows_local = profile.auth_status.mode.allows_local();
        let is_hybrid = allows_zp && allows_local;
        let show_local = self.is_local_auth_active(profile);
        let zp_block = if allows_zp && !show_local {
            Some(self.render_zephyrpass_block(profile, true, cx))
        } else {
            None
        };

        modal_card(MODAL_WIDTH_SM, cx)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(modal_heading(t!("app.onboarding.activate_title")))
                    .child(warning_tag(profile.display_name.clone())),
            )
            .when(is_hybrid, |card| {
                card.child(self.render_auth_provider_tabs("activate-provider-tabs", busy, cx))
            })
            .child(stacked_field(
                t!("app.onboarding.activation_code_label"),
                Input::new(&self.activation_code_input).disabled(busy),
            ))
            .when_some(zp_block, |card, block| card.child(block))
            .when(show_local, |card| {
                let on_submit = cx.listener(|this, _, window, cx| {
                    this.submit_activation(window, cx);
                });
                card.child(stacked_field(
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
                .child(
                    hover_button(
                        "activate-owner-submit",
                        HoverButtonKind::Primary,
                        move |btn| {
                            btn.w_full()
                                .label(t!("app.onboarding.activate_submit"))
                                .on_click(on_submit)
                        },
                    )
                    .loading(busy),
                )
            })
    }

    // Renders the Sign In / Register card adapting to AuthMode (LocalOnly / Hybrid / ZephyrPassOnly)
    // and registration mode (Open / InviteOnly / Disabled).
    fn render_auth_card(
        &mut self,
        profile: &ServerProfile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let allows_zp = profile.auth_status.mode.allows_zephyrpass()
            && profile.auth_status.zephyrpass.is_some();
        let allows_local = profile.auth_status.mode.allows_local();
        let is_hybrid = allows_zp && allows_local;
        let show_local = self.is_local_auth_active(profile);
        let invite_required = profile.auth_status.registration_mode == RegistrationMode::InviteOnly;
        let registration_closed =
            profile.auth_status.registration_mode == RegistrationMode::Disabled;
        let register_active = self.register_mode && !registration_closed;
        let busy = self.store.read(cx).is_pending(&PendingOp::AuthSubmit);
        let zp_block = if allows_zp && !show_local {
            Some(self.render_zephyrpass_block(profile, false, cx))
        } else {
            None
        };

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
                            RegistrationMode::InviteOnly => {
                                t!("app.onboarding.registration_invite")
                            }
                            RegistrationMode::Open => t!("app.onboarding.registration_open"),
                            RegistrationMode::Disabled => {
                                t!("app.onboarding.registration_closed")
                            }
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
            .when(is_hybrid, |card| {
                card.child(self.render_auth_provider_tabs("auth-provider-tabs", busy, cx))
            })
            .when_some(zp_block, |card, block| card.child(block))
            .when(show_local, |card| {
                let profile_submit = profile.clone();
                let on_submit = cx.listener(move |this, _, window, cx| {
                    this.submit_auth(&profile_submit, window, cx);
                });
                card.when(!registration_closed, |this| {
                    let tabs = TabBar::new("auth-mode-tabs")
                        .selected_index(if register_active { 1 } else { 0 })
                        .on_click(cx.listener(move |this, idx, _, cx| {
                            if busy {
                                return;
                            }
                            this.register_mode = *idx == 1;
                            cx.notify();
                        }))
                        .child(Tab::new().label(t!("app.onboarding.login_tab")))
                        .child(Tab::new().label(t!("app.onboarding.register_tab")));
                    this.child(if is_hybrid {
                        tabs.underline()
                    } else {
                        tabs.segmented()
                    })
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
                .child(
                    hover_button("auth-submit", HoverButtonKind::Primary, move |btn| {
                        btn.w_full()
                            .label(if register_active {
                                t!("app.onboarding.register_submit")
                            } else {
                                t!("app.onboarding.sign_in")
                            })
                            .on_click(on_submit)
                    })
                    .loading(busy),
                )
            })
    }
}

impl Render for OnboardingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_localized_placeholders(window, cx);
        let overlay = self.store.read(cx).active_overlay();
        let active_profile = self.store.read(cx).active_server().cloned();
        let stage_bg = stage_surface_bg(self.store.read(cx).workspace_background_opacity(), cx);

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
            return div().flex_1().h_full().bg(stage_bg).into_any_element();
        };

        div()
            .id("onboarding-scroll")
            .flex_1()
            .h_full()
            .overflow_y_scrollbar()
            .bg(stage_bg)
            .child(
                v_flex()
                    .w_full()
                    .min_h_full()
                    .p_4()
                    .items_center()
                    .justify_center()
                    .child(card),
            )
            .into_any_element()
    }
}
