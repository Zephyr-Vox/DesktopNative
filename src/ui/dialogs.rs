//! Unified native `gpui-kit` modal dialog standard (header, form body, footer) and shared
//! member-moderation modal openers (Rename, Assign Role, Server Mute).

use crate::app::{AppStore, PendingOp, with_store};
use crate::model::{CreateMuteInput, MuteKind, ScopeRef, SnowflakeId};
use crate::ui::select_items::{ScopeOption, build_role_options, build_scope_groups};
use crate::ui::server_settings::mutes::mute_kind_label;
use crate::ui::tokens::field_label;
use gpui_kit::component::{
    Disableable as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{Dialog, DialogDescription, DialogFooter},
    input::{Input, InputState},
    radio::{Radio, RadioGroup},
    select::{SearchableVec, Select, SelectGroup, SelectState},
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Div, ElementId, Entity, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Window, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Standard desktop width for form dialogs across the application.
pub const STANDARD_DIALOG_WIDTH: gpui_kit::Pixels = px(460.);

/// Applies the unified 3-part desktop dialog anatomy (`centered`, `460px`, `DialogTitle`,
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
) -> Dialog {
    dialog
        .w(STANDARD_DIALOG_WIDTH)
        .centered()
        .title(title.into())
        .child(
            v_flex()
                .w_full()
                .gap_4()
                .when_some(description, |col, desc| {
                    col.child(DialogDescription::new().child(desc))
                })
                .child(body),
        )
}

/// Builds the standardized vertical form stack inside modal dialogs (`16px` spacing between fields).
pub fn dialog_form() -> Div {
    v_flex().w_full().gap_4()
}

/// Builds a standardized dialog form field (`text_sm().font_medium()` label + `8px` gap + control).
pub fn dialog_field(label: impl Into<SharedString>, control: impl IntoElement) -> impl IntoElement {
    v_flex()
        .w_full()
        .gap_2()
        .child(field_label(label))
        .child(control)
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
    DialogFooter::new()
        .child(
            Button::new(cancel_id)
                .outline()
                .disabled(loading)
                .label(t!("app.common.cancel"))
                .on_click(|_, window, cx| {
                    window.close_dialog(cx);
                }),
        )
        .child(
            Button::new(confirm_id)
                .with_variant(confirm_variant)
                .loading(loading)
                .label(confirm_label)
                .on_click(move |_, window, cx| {
                    on_confirm(window, cx);
                }),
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
/// Renders the target identifier (when supplied) as the dialog subtitle, places the consequence
/// notice inside a warning alert, and binds the `Danger` confirmation button to `pending_op`
/// so callers close the dialog only after the asynchronous operation succeeds.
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
        let alert_id = (id_prefix, 2_u64);
        let on_confirm_click = on_confirm.clone();
        standard_dialog(
            dialog,
            title.clone(),
            target_label.clone(),
            Alert::warning(alert_id, warning_message.clone()),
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
        standard_dialog(
            dialog,
            title.clone(),
            Some(desc.clone()),
            dialog_field(
                t!("app.server_settings.members.nickname"),
                Input::new(&input).disabled(loading),
            ),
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
        standard_dialog(
            dialog,
            title.clone(),
            Some(desc.clone()),
            dialog_form()
                .child(dialog_field(
                    t!("app.server_settings.invites.role"),
                    Select::new(&role_select)
                        .w_full()
                        .disabled(loading)
                        .highlight_matches(true)
                        .search_placeholder(t!("app.common.search_role").to_string()),
                ))
                .child(dialog_field(
                    t!("app.server_settings.rbac.scope_type"),
                    Select::new(&scope_select)
                        .w_full()
                        .disabled(loading)
                        .highlight_matches(true)
                        .search_placeholder(t!("app.common.search_scope").to_string()),
                )),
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
// dialog overlay alongside the searchable Scope Select and duration/reason inputs.
struct MuteDialogBody {
    store: Entity<AppStore>,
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
            .child(dialog_field(
                t!("app.server_settings.rbac.scope_type"),
                Select::new(&self.scope_select)
                    .w_full()
                    .disabled(loading)
                    .highlight_matches(true)
                    .search_placeholder(t!("app.common.search_scope").to_string()),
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
        standard_dialog(dialog, title.clone(), Some(desc.clone()), body.clone()).footer(
            standard_dialog_footer_loading(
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
            ),
        )
    });
}
