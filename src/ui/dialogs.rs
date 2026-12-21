//! Unified native `gpui-kit` modal dialog standard (header, form body, footer) and shared
//! member-moderation modal openers (Rename, Assign Role, Server Mute).

use crate::app::{AppStore, PendingOp, with_store};
use crate::platform::TraySupport;
use crate::ui::components::{
    HoverButtonKind, close_hide_action_label, hover_button, hover_surface, inline_notice,
    lerp_oklab, render_server_card_preview, searchable_select, stacked_field,
};
use crate::ui::select_items::{
    MemberOption, ScopeOption, build_member_options_from_summaries, build_role_options,
    build_scope_groups,
};
use crate::ui::server_settings::mutes::mute_kind_label;
use crate::ui::tokens::{
    DIALOG_SELECT_MENU_MAX_HEIGHT, field_label, modal_body_text, modal_heading,
    secondary_surface_hover, ui_rem,
};
use client_core::model::{
    CloseWindowAction, CreateMuteInput, DEFAULT_PLAIN_PORT, DEFAULT_TLS_PORT, Mute, MuteKind,
    ScopeRef, ServerCard, ServerProfile, SnowflakeId,
    server_card::{is_valid_server_id, normalize_fingerprint},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, WindowExt as _,
    button::ButtonVariant,
    checkbox::Checkbox,
    dialog::{Dialog, DialogDescription, DialogFooter},
    h_flex,
    input::{Input, InputState},
    notification::Notification,
    radio::{Radio, RadioGroup},
    select::{SearchableVec, SelectGroup, SelectState},
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Div, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Rems, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Standard desktop width for form dialogs across the application (`460px` at 100%).
pub const STANDARD_DIALOG_WIDTH: Rems = ui_rem(460.);

/// Applies the unified 3-part desktop dialog anatomy (`centered`, `460px` at 100%, `DialogTitle`,
/// optional `DialogDescription` + form body in one non-duplicated body container, and `DialogFooter`).
///
/// Important: `gpui-kit`'s `Dialog::content(...)` creates a `flex_1()` container, while
/// `Dialog::child(...)` creates a second `flex_1()` scrollable container. Keeping the description
/// and form fields together inside a single `Dialog::child(...)` avoids splitting the dialog
/// height 50/50 with an empty gap.
pub fn standard_dialog(
    dialog: Dialog,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    body: impl IntoElement,
    cx: &App,
) -> Dialog {
    let has_description = description.is_some();
    dialog
        .w(STANDARD_DIALOG_WIDTH.to_pixels(cx.theme().font_size))
        .centered()
        .title(modal_heading(title.into()))
        .child(
            v_flex()
                .w_full()
                .gap_4()
                // `gpui-kit`'s `Dialog` places only `8px` (`gap_y_2`) between `DialogTitle` and
                // its body slot (intended for a tightly paired `DialogDescription`). When no
                // description is present, add `8px` top padding so the title-to-body gap matches
                // the `16px` body-to-footer gap symmetrically.
                .when(!has_description, |col| col.pt_2())
                .when_some(description, |col, desc| {
                    col.child(DialogDescription::new().child(desc))
                })
                .child(body),
        )
}

/// Applies [`standard_dialog`] and locks dismissal (`X`, backdrop click, Escape) while `loading`
/// is `true` so in-flight mutations cannot be accidentally dismissed mid-request.
pub fn standard_dialog_loading(
    dialog: Dialog,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    loading: bool,
    body: impl IntoElement,
    cx: &App,
) -> Dialog {
    standard_dialog(dialog, title, description, body, cx)
        .close_button(!loading)
        .overlay_closable(!loading)
        .keyboard(!loading)
}

/// Builds the standardized vertical form stack inside modal dialogs (`16px` spacing between fields).
pub fn dialog_form() -> Div {
    v_flex().w_full().gap_4()
}

/// Builds a standardized dialog form field (`text_sm().font_medium()` label + `8px` gap + control).
pub fn dialog_field(label: impl Into<SharedString>, control: impl IntoElement) -> impl IntoElement {
    stacked_field(label, control)
}

/// Builds a standardized two-button [`DialogFooter`] (`Cancel` outline on the left, confirm
/// action on the right, both `Size::Medium`) that disables dismissal and spins the confirm
/// button while `loading` is `true`.
pub fn standard_dialog_footer_loading(
    cancel_id: impl Into<ElementId>,
    confirm_id: impl Into<ElementId>,
    confirm_label: impl Into<SharedString>,
    confirm_variant: ButtonVariant,
    loading: bool,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
) -> DialogFooter {
    let confirm_kind = HoverButtonKind::from_variant(confirm_variant, false);
    let confirm_label: SharedString = confirm_label.into();
    DialogFooter::new()
        .child(
            hover_button(cancel_id, HoverButtonKind::Outline, |btn| {
                btn.label(t!("app.common.cancel"))
                    .on_click(|_, window, cx| {
                        window.close_dialog(cx);
                    })
            })
            .disabled(loading),
        )
        .child(
            hover_button(confirm_id, confirm_kind, move |btn| {
                btn.label(confirm_label).on_click(move |_, window, cx| {
                    on_confirm(window, cx);
                })
            })
            .loading(loading),
        )
}

/// Builds a standardized two-button [`DialogFooter`] (`Cancel` outline on the left, confirm
/// action on the right, both `Size::Medium`).
#[allow(dead_code)]
pub fn standard_dialog_footer(
    cancel_id: impl Into<ElementId>,
    confirm_id: impl Into<ElementId>,
    confirm_label: impl Into<SharedString>,
    confirm_variant: ButtonVariant,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
) -> DialogFooter {
    standard_dialog_footer_loading(
        cancel_id,
        confirm_id,
        confirm_label,
        confirm_variant,
        false,
        on_confirm,
    )
}

/// Opens a standardized destructive confirmation dialog backed by `pending_op` loading feedback.
///
/// Renders the target identifier (when supplied) as the dialog subtitle, places the confirmation
/// prompt directly inside the dialog body without a nested alert card, and binds the `Danger`
/// confirmation button to `pending_op` so callers close the dialog only after the asynchronous
/// operation succeeds.
#[allow(clippy::too_many_arguments)]
pub fn open_confirm_dialog(
    store: Entity<AppStore>,
    pending_op: PendingOp,
    id_prefix: &'static str,
    title: impl Into<SharedString>,
    target_label: Option<SharedString>,
    warning_message: impl Into<SharedString>,
    confirm_label: impl Into<SharedString>,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let title: SharedString = title.into();
    let warning_message: SharedString = warning_message.into();
    let confirm_label: SharedString = confirm_label.into();
    let on_confirm = std::rc::Rc::new(on_confirm);

    window.open_dialog(cx, move |dialog, _, cx| {
        let loading = store.read(cx).is_pending(&pending_op);
        let cancel_id = (id_prefix, 0_u64);
        let confirm_id = (id_prefix, 1_u64);
        let on_confirm_click = on_confirm.clone();
        standard_dialog_loading(
            dialog,
            title.clone(),
            target_label.clone(),
            loading,
            modal_body_text(warning_message.clone(), cx),
            cx,
        )
        .footer(standard_dialog_footer_loading(
            cancel_id,
            confirm_id,
            confirm_label.clone(),
            ButtonVariant::Danger,
            loading,
            move |window, cx| {
                on_confirm_click(window, cx);
            },
        ))
    });
}

// Stateful body view for editing an existing server's `ServerCard` via link paste or manual fields.
struct EditServerDialogBody {
    store: Entity<AppStore>,
    server_id: String,
    base_path: String,
    manual_mode: bool,
    manual_tls: bool,
    card_url_input: Entity<InputState>,
    host_input: Entity<InputState>,
    port_input: Entity<InputState>,
    fp_input: Entity<InputState>,
    target_server_id_input: Entity<InputState>,
    invite_input: Entity<InputState>,
}

impl EditServerDialogBody {
    // Validates and parses either the ServerCard link or manual fields into a `ServerCard`.
    fn parse_card(&self, cx: &App) -> Option<ServerCard> {
        if !self.manual_mode {
            let raw = self.card_url_input.read(cx).value();
            return ServerCard::parse(&raw).ok();
        }
        let host = self.host_input.read(cx).value().trim().to_string();
        if host.is_empty() {
            return None;
        }
        let port_raw = self.port_input.read(cx).value();
        let port_trimmed = port_raw.trim();
        let port = if port_trimmed.is_empty() {
            if self.manual_tls {
                DEFAULT_TLS_PORT
            } else {
                DEFAULT_PLAIN_PORT
            }
        } else {
            let parsed = port_trimmed.parse::<u16>().ok()?;
            if parsed == 0 {
                return None;
            }
            parsed
        };
        let invite = {
            let v = self.invite_input.read(cx).value().trim().to_string();
            (!v.is_empty()).then_some(v)
        };
        let target_server_id = {
            let v = self
                .target_server_id_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            if v.is_empty() {
                None
            } else if is_valid_server_id(&v) {
                Some(v)
            } else {
                return None;
            }
        };
        let fingerprint = if self.manual_tls {
            let fp_raw = self.fp_input.read(cx).value();
            if fp_raw.trim().is_empty() {
                None
            } else {
                Some(normalize_fingerprint(&fp_raw).ok()?)
            }
        } else {
            None
        };
        Some(ServerCard {
            tls: self.manual_tls,
            host,
            port,
            base_path: self.base_path.clone(),
            fingerprint,
            server_id: target_server_id,
            invite,
        })
    }
}

impl Render for EditServerDialogBody {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self
            .store
            .read(cx)
            .is_pending(&PendingOp::UpdateServer(self.server_id.clone()));
        let parsed_preview = if !self.manual_mode {
            let raw = self.card_url_input.read(cx).value();
            if raw.trim().is_empty() {
                None
            } else {
                Some(ServerCard::parse(&raw))
            }
        } else {
            None
        };

        dialog_form()
            .child(
                TabBar::new("edit-server-mode-tabs")
                    .segmented()
                    .selected_index(if self.manual_mode { 1 } else { 0 })
                    .on_click(cx.listener(move |this, idx, _, cx| {
                        if busy {
                            return;
                        }
                        this.manual_mode = *idx == 1;
                        cx.notify();
                    }))
                    .child(Tab::new().label(t!("app.onboarding.mode_card")))
                    .child(Tab::new().label(t!("app.onboarding.mode_manual"))),
            )
            .when(!self.manual_mode, |form| {
                form.child(dialog_field(
                    t!("app.onboarding.card_url_label"),
                    Input::new(&self.card_url_input)
                        .cleanable(true)
                        .disabled(busy),
                ))
                .when_some(parsed_preview, |card, result| {
                    card.child(render_server_card_preview(result, cx))
                })
            })
            .when(self.manual_mode, |form| {
                form.child(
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
                            Switch::new("edit-server-tls-switch")
                                .checked(self.manual_tls)
                                .disabled(busy)
                                .on_change(cx.listener(|this, checked, _, cx| {
                                    this.manual_tls = *checked;
                                    cx.notify();
                                })),
                        ),
                )
                .when(self.manual_tls, |box_el| {
                    box_el.child(dialog_field(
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
                .child(dialog_field(
                    t!("app.onboarding.server_id_optional_label"),
                    Input::new(&self.target_server_id_input).disabled(busy),
                ))
                .child(dialog_field(
                    t!("app.onboarding.invite_optional_label"),
                    Input::new(&self.invite_input).disabled(busy),
                ))
            })
    }
}

/// Opens the standardized modal dialog to edit an existing server's `ServerCard` connection details.
pub fn open_edit_server_dialog(
    store: Entity<AppStore>,
    profile: ServerProfile,
    window: &mut Window,
    cx: &mut App,
) {
    let server_id = profile.id.clone();
    let base_path = profile.card.base_path.clone();
    let canonical_url = profile.card.to_canonical_url();
    let host = profile.card.host.clone();
    let port = profile.card.port.to_string();
    let fp = profile.card.fingerprint.clone().unwrap_or_default();
    let target_server_id = profile.card.server_id.clone().unwrap_or_default();
    let invite = profile.card.invite.clone().unwrap_or_default();

    let card_url_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.onboarding.card_url_placeholder").to_string())
            .default_value(canonical_url)
    });
    let host_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.onboarding.host_placeholder").to_string())
            .default_value(host)
    });
    let port_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.onboarding.port_placeholder").to_string())
            .default_value(port)
    });
    let fp_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.onboarding.fingerprint_placeholder").to_string())
            .default_value(fp)
    });
    let target_server_id_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.onboarding.server_id_placeholder").to_string())
            .default_value(target_server_id)
    });
    let invite_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.onboarding.invite_placeholder").to_string())
            .default_value(invite)
    });

    let body = cx.new(|_| EditServerDialogBody {
        store: store.clone(),
        server_id: server_id.clone(),
        base_path,
        manual_mode: true,
        manual_tls: profile.card.tls,
        card_url_input,
        host_input,
        port_input,
        fp_input,
        target_server_id_input,
        invite_input,
    });

    let title: SharedString = t!("app.server_menu.edit_server_title").into();
    let desc: SharedString = profile.display_name.into();

    window.open_dialog(cx, move |dialog, _, cx| {
        let loading = store
            .read(cx)
            .is_pending(&PendingOp::UpdateServer(server_id.clone()));
        let body_save = body.clone();
        let store_save = store.clone();
        let server_id_save = server_id.clone();
        standard_dialog_loading(
            dialog,
            title.clone(),
            Some(desc.clone()),
            loading,
            body.clone(),
            cx,
        )
        .footer(standard_dialog_footer_loading(
            "edit-server-cancel",
            "edit-server-confirm",
            t!("app.common.save"),
            ButtonVariant::Primary,
            loading,
            move |window, cx| {
                let Some(card) = body_save.read(cx).parse_card(cx) else {
                    window
                        .push_notification(Notification::error(t!("app.error.invalid_input")), cx);
                    return;
                };
                let sid = server_id_save.clone();
                with_store(&store_save, cx, |s, cx| {
                    s.update_server_card(sid, card, true, window, cx);
                });
            },
        ))
    });
}

/// Opens the standardized modal dialog to rename a server member's display nickname.
pub fn open_rename_member_dialog(
    store: Entity<AppStore>,
    target_user_id: SnowflakeId,
    current_nickname: String,
    window: &mut Window,
    cx: &mut App,
) {
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.server_settings.members.nickname_placeholder").to_string())
            .default_value(current_nickname.clone())
    });

    let title: SharedString = t!("app.server_settings.members.edit_nickname").into();
    let desc: SharedString = current_nickname.into();

    window.open_dialog(cx, move |dialog, _, cx| {
        let loading = store
            .read(cx)
            .is_pending(&PendingOp::MemberAction(target_user_id));
        let input_save = input.clone();
        let store_save = store.clone();
        standard_dialog_loading(
            dialog,
            title.clone(),
            Some(desc.clone()),
            loading,
            dialog_field(
                t!("app.server_settings.members.nickname"),
                Input::new(&input).disabled(loading),
            ),
            cx,
        )
        .footer(standard_dialog_footer_loading(
            "rename-cancel",
            "rename-confirm",
            t!("app.common.save"),
            ButtonVariant::Primary,
            loading,
            move |window, cx| {
                let nick = input_save.read(cx).value();
                with_store(&store_save, cx, |s, cx| {
                    s.admin_update_nickname(target_user_id, &nick, true, window, cx);
                });
            },
        ))
    });
}

/// Opens the standardized modal dialog to assign a role to `target_user_id` at a searchable scope.
pub fn open_assign_role_dialog(
    store: Entity<AppStore>,
    target_user_id: SnowflakeId,
    target_nickname: String,
    default_scope: ScopeRef,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(snap) = store.read(cx).snapshot().cloned() else {
        return;
    };
    let self_rank = snap.self_server_rank();
    let assignable: Vec<_> = snap
        .sorted_roles()
        .into_iter()
        .filter(|r| r.key != "owner" && r.rank < self_rank)
        .collect();
    let default_role_key = assignable.first().map(|r| r.key.clone());

    let role_items = build_role_options(assignable);
    let role_select = cx.new(|cx| {
        let mut st = SelectState::new(role_items, None, window, cx).searchable(true);
        if let Some(ref key) = default_role_key {
            st.set_selected_value(key, window, cx);
        }
        st
    });

    let scope_groups = build_scope_groups(&snap);
    let scope_select = cx.new(|cx| {
        let mut st = SelectState::new(scope_groups, None, window, cx).searchable(true);
        st.set_selected_value(&default_scope, window, cx);
        st
    });

    let title: SharedString = t!("app.members.assign_role_title").into();
    let desc: SharedString = target_nickname.into();

    window.open_dialog(cx, move |dialog, _, cx| {
        let loading = store.read(cx).is_pending(&PendingOp::CreateBinding);
        let role_select_save = role_select.clone();
        let scope_select_save = scope_select.clone();
        let store_save = store.clone();
        standard_dialog_loading(
            dialog,
            title.clone(),
            Some(desc.clone()),
            loading,
            dialog_form()
                .child(dialog_field(
                    t!("app.server_settings.invites.role"),
                    searchable_select(
                        &role_select,
                        DIALOG_SELECT_MENU_MAX_HEIGHT,
                        loading,
                        t!("app.common.search_role"),
                        cx,
                    ),
                ))
                .child(dialog_field(
                    t!("app.server_settings.rbac.scope_type"),
                    searchable_select(
                        &scope_select,
                        DIALOG_SELECT_MENU_MAX_HEIGHT,
                        loading,
                        t!("app.common.search_scope"),
                        cx,
                    ),
                )),
            cx,
        )
        .footer(standard_dialog_footer_loading(
            "assign-role-cancel",
            "assign-role-confirm",
            t!("app.server_settings.rbac.add_binding"),
            ButtonVariant::Primary,
            loading,
            move |window, cx| {
                let role_key = role_select_save.read(cx).selected_value().cloned();
                let scope = scope_select_save
                    .read(cx)
                    .selected_value()
                    .copied()
                    .unwrap_or_else(ScopeRef::server);
                if let Some(key) = role_key {
                    with_store(&store_save, cx, |s, cx| {
                        s.create_binding(target_user_id, &key, scope, true, window, cx);
                    });
                }
            },
        ))
    });
}

// Stateful body view for the Server Mute modal so RadioGroup selection updates live inside the
// dialog overlay alongside the searchable Scope Select, optional Member Select, and duration/reason inputs.
struct MuteDialogBody {
    store: Entity<AppStore>,
    member_select: Option<Entity<SelectState<SearchableVec<MemberOption>>>>,
    scope_select: Entity<SelectState<SearchableVec<SelectGroup<ScopeOption>>>>,
    kind: MuteKind,
    duration_input: Entity<InputState>,
    reason_input: Entity<InputState>,
}

const MUTE_KINDS: [MuteKind; 3] = [MuteKind::Voice, MuteKind::DesktopAudio, MuteKind::Text];

impl Render for MuteDialogBody {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected_idx = MUTE_KINDS.iter().position(|k| *k == self.kind);
        let loading = self.store.read(cx).is_pending(&PendingOp::CreateMute);

        dialog_form()
            .when_some(self.member_select.clone(), |form, member_select| {
                form.child(dialog_field(
                    t!("app.server_settings.mutes.member"),
                    searchable_select(
                        &member_select,
                        DIALOG_SELECT_MENU_MAX_HEIGHT,
                        loading,
                        t!("app.common.search_member"),
                        cx,
                    ),
                ))
            })
            .child(dialog_field(
                t!("app.server_settings.rbac.scope_type"),
                searchable_select(
                    &self.scope_select,
                    DIALOG_SELECT_MENU_MAX_HEIGHT,
                    loading,
                    t!("app.common.search_scope"),
                    cx,
                ),
            ))
            .child(dialog_field(
                t!("app.server_settings.mutes.kind"),
                RadioGroup::horizontal("mute-dlg-kind-group")
                    .selected_index(selected_idx)
                    .disabled(loading)
                    .on_change(cx.listener(|this, idx, _, cx| {
                        if let Some(&kind) = MUTE_KINDS.get(*idx) {
                            this.kind = kind;
                            cx.notify();
                        }
                    }))
                    .children(MUTE_KINDS.into_iter().enumerate().map(|(idx, kind)| {
                        Radio::new(("mute-dlg-kind", idx)).label(mute_kind_label(kind))
                    })),
            ))
            .child(dialog_field(
                t!("app.server_settings.mutes.duration_minutes"),
                Input::new(&self.duration_input).disabled(loading),
            ))
            .child(dialog_field(
                t!("app.server_settings.mutes.reason"),
                Input::new(&self.reason_input).disabled(loading),
            ))
    }
}

/// Opens the standardized modal dialog to reset a member's password with explicit confirmation
/// and client-side password strength validation.
pub fn open_reset_password_dialog(
    store: Entity<AppStore>,
    target_user_id: SnowflakeId,
    member_label: String,
    window: &mut Window,
    cx: &mut App,
) {
    let new_pw_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.onboarding.password_placeholder").to_string())
            .masked(true)
    });
    let confirm_pw_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.onboarding.password_placeholder").to_string())
            .masked(true)
    });
    let title: SharedString = t!("app.server_settings.members.reset_password_title").into();
    let desc: SharedString = format!(
        "{member_label} — {}",
        t!("app.server_settings.members.reset_password_desc")
    )
    .into();

    window.open_dialog(cx, move |dialog, _, cx| {
        let loading = store
            .read(cx)
            .is_pending(&PendingOp::MemberAction(target_user_id));
        let new_pw_save = new_pw_input.clone();
        let confirm_pw_save = confirm_pw_input.clone();
        let store_save = store.clone();
        standard_dialog_loading(
            dialog,
            title.clone(),
            Some(desc.clone()),
            loading,
            dialog_form()
                .child(dialog_field(
                    t!("app.server_settings.members.new_password_label"),
                    Input::new(&new_pw_input).mask_toggle().disabled(loading),
                ))
                .child(dialog_field(
                    t!("app.server_settings.members.confirm_password_label"),
                    Input::new(&confirm_pw_input)
                        .mask_toggle()
                        .disabled(loading),
                )),
            cx,
        )
        .footer(standard_dialog_footer_loading(
            "reset-pw-cancel",
            "reset-pw-confirm",
            t!("app.server_settings.members.reset_password"),
            ButtonVariant::Danger,
            loading,
            move |window, cx| {
                let new_pw = new_pw_save.read(cx).value().to_string();
                let confirm_pw = confirm_pw_save.read(cx).value().to_string();
                let valid_strength = (8..=128).contains(&new_pw.len())
                    && new_pw.bytes().any(|b| b.is_ascii_alphabetic())
                    && new_pw.bytes().any(|b| b.is_ascii_digit());
                if !valid_strength {
                    window.push_notification(
                        Notification::error(t!(
                            "app.server_settings.members.password_requirements"
                        )),
                        cx,
                    );
                    return;
                }
                if new_pw != confirm_pw {
                    window.push_notification(
                        Notification::error(t!("app.server_settings.members.password_mismatch")),
                        cx,
                    );
                    return;
                }
                with_store(&store_save, cx, |s, cx| {
                    s.admin_reset_password(target_user_id, &new_pw, true, window, cx);
                });
            },
        ))
    });
}

/// Opens the standardized modal dialog to create a new scoped moderation mute from the Mutes tab,
/// allowing the administrator to pick both target member and scope.
pub fn open_create_mute_dialog(
    store: Entity<AppStore>,
    default_scope: ScopeRef,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(snap) = store.read(cx).snapshot().cloned() else {
        return;
    };
    let member_options = build_member_options_from_summaries(&snap.users, Some(snap.self_state.id));
    let default_member = snap
        .users
        .iter()
        .find(|u| u.id != snap.self_state.id)
        .map(|u| u.id);
    let member_select = cx.new(|cx| {
        let mut st = SelectState::new(member_options, None, window, cx).searchable(true);
        if let Some(uid) = default_member {
            st.set_selected_value(&uid, window, cx);
        }
        st
    });

    let scope_groups = build_scope_groups(&snap);
    let scope_select = cx.new(|cx| {
        let mut st = SelectState::new(scope_groups, None, window, cx).searchable(true);
        st.set_selected_value(&default_scope, window, cx);
        st
    });
    let duration_input = cx.new(|cx| InputState::new(window, cx).default_value("30"));
    let reason_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.server_settings.mutes.reason_placeholder").to_string())
    });

    let body = cx.new(|_| MuteDialogBody {
        store: store.clone(),
        member_select: Some(member_select),
        scope_select,
        kind: MuteKind::Voice,
        duration_input,
        reason_input,
    });

    let title: SharedString = t!("app.server_settings.mutes.create_mute").into();

    window.open_dialog(cx, move |dialog, _, cx| {
        let loading = store.read(cx).is_pending(&PendingOp::CreateMute);
        let body_save = body.clone();
        let store_save = store.clone();
        standard_dialog_loading(dialog, title.clone(), None, loading, body.clone(), cx).footer(
            standard_dialog_footer_loading(
                "create-mute-cancel",
                "create-mute-confirm",
                t!("app.members.mute_confirm"),
                ButtonVariant::Primary,
                loading,
                move |window, cx| {
                    let (target_uid, scope, kind, duration_raw, reason) = {
                        let st = body_save.read(cx);
                        let uid = st
                            .member_select
                            .as_ref()
                            .and_then(|sel| sel.read(cx).selected_value().copied());
                        let scope = st
                            .scope_select
                            .read(cx)
                            .selected_value()
                            .copied()
                            .unwrap_or_else(ScopeRef::server);
                        let duration_raw = st.duration_input.read(cx).value().trim().to_string();
                        let reason = st.reason_input.read(cx).value().to_string();
                        (uid, scope, st.kind, duration_raw, reason)
                    };
                    let Some(user_id) = target_uid else {
                        window.push_notification(
                            Notification::error(t!("app.error.invalid_input")),
                            cx,
                        );
                        return;
                    };
                    let duration = if duration_raw.is_empty() {
                        None
                    } else {
                        match duration_raw.parse::<u64>() {
                            Ok(0) => None,
                            Ok(mins) => Some(mins),
                            Err(_) => {
                                window.push_notification(
                                    Notification::error(t!("app.error.invalid_input")),
                                    cx,
                                );
                                return;
                            }
                        }
                    };
                    with_store(&store_save, cx, |s, cx| {
                        s.create_mute(
                            CreateMuteInput {
                                scope,
                                user_id,
                                kind,
                                duration_minutes: duration,
                                reason,
                            },
                            true,
                            window,
                            cx,
                        );
                    });
                },
            ),
        )
    });
}

/// Opens the standardized modal dialog to edit an existing moderation mute's duration or reason.
pub fn open_edit_mute_dialog(
    store: Entity<AppStore>,
    mute: Mute,
    member_name: String,
    window: &mut Window,
    cx: &mut App,
) {
    let default_mins = match mute.expires_at {
        None => "0".to_string(),
        Some(expires_ms) => {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
                .unwrap_or(0);
            let rem_mins = (expires_ms.saturating_sub(now_ms).max(60_000) + 59_999) / 60_000;
            rem_mins.to_string()
        }
    };
    let duration_input = cx.new(|cx| InputState::new(window, cx).default_value(default_mins));
    let reason_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.server_settings.mutes.reason_placeholder").to_string())
            .default_value(mute.reason.clone())
    });
    let mute_id = mute.id;
    let etag = mute.etag();
    let title: SharedString = t!("app.server_settings.mutes.edit_mute").into();
    let desc: SharedString = format!(
        "{member_name} — {}",
        t!("app.server_settings.mutes.edit_mute_desc")
    )
    .into();

    window.open_dialog(cx, move |dialog, _, cx| {
        let loading = store.read(cx).is_pending(&PendingOp::MuteMutate(mute_id));
        let duration_save = duration_input.clone();
        let reason_save = reason_input.clone();
        let store_save = store.clone();
        let etag_save = etag.clone();
        standard_dialog_loading(
            dialog,
            title.clone(),
            Some(desc.clone()),
            loading,
            dialog_form()
                .child(dialog_field(
                    t!("app.server_settings.mutes.duration_minutes"),
                    Input::new(&duration_input).disabled(loading),
                ))
                .child(dialog_field(
                    t!("app.server_settings.mutes.reason"),
                    Input::new(&reason_input).disabled(loading),
                )),
            cx,
        )
        .footer(standard_dialog_footer_loading(
            "edit-mute-cancel",
            "edit-mute-confirm",
            t!("app.common.save"),
            ButtonVariant::Primary,
            loading,
            move |window, cx| {
                let duration_raw = duration_save.read(cx).value().trim().to_string();
                let duration = if duration_raw.is_empty() {
                    None
                } else {
                    match duration_raw.parse::<u64>() {
                        Ok(0) => None,
                        Ok(mins) => Some(mins),
                        Err(_) => {
                            window.push_notification(
                                Notification::error(t!("app.error.invalid_input")),
                                cx,
                            );
                            return;
                        }
                    }
                };
                let reason = reason_save.read(cx).value().to_string();
                with_store(&store_save, cx, |s, cx| {
                    s.update_mute(mute_id, &etag_save, duration, &reason, true, window, cx);
                });
            },
        ))
    });
}

/// Opens the standardized modal dialog to apply a scoped server moderation mute (`Voice`,
/// `Desktop Audio`, or `Text`) to `target_user_id`.
pub fn open_member_mute_dialog(
    store: Entity<AppStore>,
    target_user_id: SnowflakeId,
    target_nickname: String,
    default_scope: ScopeRef,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(snap) = store.read(cx).snapshot().cloned() else {
        return;
    };

    let scope_groups = build_scope_groups(&snap);
    let scope_select = cx.new(|cx| {
        let mut st = SelectState::new(scope_groups, None, window, cx).searchable(true);
        st.set_selected_value(&default_scope, window, cx);
        st
    });
    let duration_input = cx.new(|cx| InputState::new(window, cx).default_value("30"));
    let reason_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("app.server_settings.mutes.reason_placeholder").to_string())
    });

    let body = cx.new(|_| MuteDialogBody {
        store: store.clone(),
        member_select: None,
        scope_select,
        kind: MuteKind::Voice,
        duration_input,
        reason_input,
    });

    let title: SharedString = t!("app.members.mute_member").into();
    let desc: SharedString = target_nickname.into();

    window.open_dialog(cx, move |dialog, _, cx| {
        let loading = store.read(cx).is_pending(&PendingOp::CreateMute);
        let body_save = body.clone();
        let store_save = store.clone();
        standard_dialog_loading(
            dialog,
            title.clone(),
            Some(desc.clone()),
            loading,
            body.clone(),
            cx,
        )
        .footer(standard_dialog_footer_loading(
            "mute-dlg-cancel",
            "mute-dlg-confirm",
            t!("app.members.mute_confirm"),
            ButtonVariant::Primary,
            loading,
            move |window, cx| {
                let (scope, kind, duration, reason) = {
                    let st = body_save.read(cx);
                    let scope = st
                        .scope_select
                        .read(cx)
                        .selected_value()
                        .copied()
                        .unwrap_or_else(ScopeRef::server);
                    let duration = st.duration_input.read(cx).value().parse::<u64>().ok();
                    let reason = st.reason_input.read(cx).value().to_string();
                    (scope, st.kind, duration, reason)
                };
                with_store(&store_save, cx, |s, cx| {
                    s.create_mute(
                        CreateMuteInput {
                            scope,
                            user_id: target_user_id,
                            kind,
                            duration_minutes: duration,
                            reason,
                        },
                        true,
                        window,
                        cx,
                    );
                });
            },
        ))
    });
}

// Stateful body view for the main-window close confirmation modal, holding the selected
// radio option (`HideToTray` vs `Quit`) and the "Don't ask again" checkbox state.
struct CloseWindowDialogBody {
    action: CloseWindowAction,
    remember: bool,
    tray_support: TraySupport,
}

// Edge position of a radio option row inside `CloseWindowDialogBody`'s grouped container.
#[derive(Clone, Copy)]
enum CloseOptionPosition {
    Top,
    Bottom,
}

impl CloseWindowDialogBody {
    // Renders one full-width clickable radio row inside the close-options grouped container.
    fn render_option_row(
        &self,
        row_id: &'static str,
        radio_id: &'static str,
        option: CloseWindowAction,
        label: SharedString,
        position: CloseOptionPosition,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.action == option;
        let on_row_click = cx.listener(move |this, _, _, cx| {
            this.action = option;
            cx.notify();
        });
        let on_radio_change = cx.listener(move |this, _, _, cx| {
            this.action = option;
            cx.notify();
        });
        hover_surface(row_id, move |t, cx| {
            // GPUI's `overflow_hidden` clips to an axis-aligned rectangle rather than border radii,
            // so edge rows apply a concentric inner radius (`radius_lg - 1px`) to keep hover fills
            // inside the rounded container border.
            let inner_radius = (cx.theme().radius_lg - px(1.)).max(px(0.));
            h_flex()
                .id(row_id)
                .w_full()
                .px_4()
                .py_3()
                .gap_3()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .map(|row| match position {
                    CloseOptionPosition::Top => {
                        row.rounded_tl(inner_radius).rounded_tr(inner_radius)
                    }
                    CloseOptionPosition::Bottom => row
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .rounded_bl(inner_radius)
                        .rounded_br(inner_radius),
                })
                .bg(lerp_oklab(
                    cx.theme().secondary,
                    secondary_surface_hover(cx),
                    t,
                ))
                .on_click(on_row_click)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .line_height(ui_rem(20.))
                        .text_color(cx.theme().foreground)
                        .child(label),
                )
                .child(
                    Radio::new(radio_id)
                        .checked(selected)
                        .on_change(on_radio_change),
                )
        })
    }
}

impl Render for CloseWindowDialogBody {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .rounded(cx.theme().radius_lg)
            .bg(cx.theme().secondary)
            .border_1()
            .border_color(cx.theme().border)
            .overflow_hidden()
            .child(self.render_option_row(
                "close-opt-hide-tray",
                "close-opt-hide-tray-radio",
                CloseWindowAction::HideToTray,
                close_hide_action_label(self.tray_support),
                CloseOptionPosition::Top,
                cx,
            ))
            .child(self.render_option_row(
                "close-opt-quit",
                "close-opt-quit-radio",
                CloseWindowAction::Quit,
                t!("app.close_dialog.quit_app").into(),
                CloseOptionPosition::Bottom,
                cx,
            ))
    }
}

// Persists optional "Don't ask again" choice in `store` and dispatches the resolved close
// outcome through the injected `DesktopWindowHost` without holding any `AppStore` borrow.
fn apply_close_window_action(
    store: &Entity<AppStore>,
    action: CloseWindowAction,
    remember: bool,
    window: &mut Window,
    cx: &mut App,
) {
    with_store(store, cx, |s, cx| {
        s.set_close_dialog_open(false, cx);
        s.record_close_choice(action, remember, cx);
    });
    let host = store.read(cx).window_host();
    match action {
        CloseWindowAction::HideToTray => {
            host.hide_to_tray(window, cx);
        }
        CloseWindowAction::Quit => {
            host.quit_application(cx);
        }
    }
}

/// Handles a main-window close request from the OS window frame, keyboard shortcut, or title bar.
///
/// Executes immediately when the user configured a non-prompting
/// [`client_core::model::CloseWindowBehavior`], or activates the window and opens
/// [`open_close_confirm_dialog`] when set to `Ask`.
pub fn handle_window_close_request(store: &Entity<AppStore>, window: &mut Window, cx: &mut App) {
    let resolved = store.read(cx).close_window_behavior().resolve_close();
    if let Some(action) = resolved {
        apply_close_window_action(store, action, false, window, cx);
        return;
    }

    // Bring the window forward first in case the close came from the taskbar while minimized.
    window.activate_window();
    open_close_confirm_dialog(store, window, cx);
}

/// Opens the standardized modal dialog asking whether to hide the window to the system tray
/// or quit the application, with a "Don't ask again" checkbox in the footer.
pub fn open_close_confirm_dialog(store: &Entity<AppStore>, window: &mut Window, cx: &mut App) {
    if store.read(cx).close_dialog_open() && window.has_active_dialog(cx) {
        return;
    }

    let (initial_action, tray_support) = {
        let state = store.read(cx);
        (state.last_close_action(), state.tray_support())
    };
    with_store(store, cx, |s, cx| s.set_close_dialog_open(true, cx));

    let body = cx.new(|_| CloseWindowDialogBody {
        action: initial_action,
        remember: false,
        tray_support,
    });
    let store = store.clone();
    let title: SharedString = t!("app.close_dialog.title").into();

    window.open_dialog(cx, move |dialog, _, cx| {
        let remember = body.read(cx).remember;
        let body_remember = body.clone();
        let body_ok = body.clone();
        let body_confirm = body.clone();
        let store_close = store.clone();
        let store_cancel = store.clone();
        let store_ok = store.clone();
        let store_confirm = store.clone();

        standard_dialog(dialog, title.clone(), None, body.clone(), cx)
            .on_close(move |_, _, cx| {
                with_store(&store_close, cx, |s, cx| s.set_close_dialog_open(false, cx));
            })
            .on_ok(move |_, window, cx| {
                let (action, remember) = {
                    let b = body_ok.read(cx);
                    (b.action, b.remember)
                };
                apply_close_window_action(&store_ok, action, remember, window, cx);
                true
            })
            .footer(
                DialogFooter::new()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(
                        Checkbox::new("close-dlg-remember")
                            .checked(remember)
                            .label(t!("app.close_dialog.dont_ask_again").to_string())
                            .on_change(move |checked, window, cx| {
                                body_remember.update(cx, |b, cx| {
                                    b.remember = *checked;
                                    cx.notify();
                                });
                                window.refresh();
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(hover_button(
                                "close-dlg-cancel",
                                HoverButtonKind::Outline,
                                move |btn| {
                                    btn.label(t!("app.common.cancel")).on_click(
                                        move |_, window, cx| {
                                            with_store(&store_cancel, cx, |s, cx| {
                                                s.set_close_dialog_open(false, cx);
                                            });
                                            window.close_dialog(cx);
                                        },
                                    )
                                },
                            ))
                            .child(hover_button(
                                "close-dlg-confirm",
                                HoverButtonKind::Primary,
                                move |btn| {
                                    btn.label(t!("app.common.confirm")).on_click(
                                        move |_, window, cx| {
                                            let (action, remember) = {
                                                let b = body_confirm.read(cx);
                                                (b.action, b.remember)
                                            };
                                            window.close_dialog(cx);
                                            apply_close_window_action(
                                                &store_confirm,
                                                action,
                                                remember,
                                                window,
                                                cx,
                                            );
                                        },
                                    )
                                },
                            )),
                    ),
            )
    });
}
