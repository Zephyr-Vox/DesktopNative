//! Scoped role bindings, permission configuration matrix, and owner transfer sub-tabs.

use crate::app::{AppStore, PendingOp, with_store};
use crate::ui::components::{
    HoverButtonKind, accent_tag, hover_button, hover_labeled_button, localized_permission_label,
    render_list_skeleton, render_resource_error, secondary_tag, setting_select_row, warning_tag,
};
use crate::ui::dialogs::open_confirm_dialog;
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::server_settings::rbac::format_scope;
use crate::ui::tokens::{setting_item_row, ui_rem};
use client_core::model::*;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size, StyledExt as _,
    checkbox::Checkbox,
    group_box::{GroupBox, GroupBoxVariants as _},
    h_flex,
    skeleton::Skeleton,
    v_flex,
};
use gpui_kit::{
    Context, Entity, IntoElement, ParentElement as _, SharedString, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};
use rust_i18n::t;

impl ServerSettingsView {
    // Renders the Role Bindings sub-tab across server, group, and channel scopes using searchable Selects.
    pub(super) fn render_bindings_subtab(
        &mut self,
        snap: &ServerSnapshot,
        store: &Entity<AppStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale_tag = store.read(cx).locale().code();
        self.rbac
            .sync_binding_dropdowns(snap, locale_tag, window, cx);
        store.update(cx, |s, cx| s.ensure_bindings(cx));
        let bindings_res = store.read(cx).bindings_resource().clone();
        let bindings = bindings_res.data().cloned();
        let bindings_err = bindings_res.error().cloned();
        let creating_binding = store.read(cx).is_pending(&PendingOp::CreateBinding);
        let users_by_id = snap.user_index();

        v_flex()
            .w_full()
            .gap_4()
            .child(
                GroupBox::new().id("rbac-assign-box").outline().child(
                    v_flex()
                        .w_full()
                        .gap_3()
                        .child(setting_select_row(
                            t!("app.server_settings.rbac.member"),
                            &self.rbac.binding_user_select,
                            creating_binding,
                            t!("app.common.search_member"),
                            false,
                            cx,
                        ))
                        .child(setting_select_row(
                            t!("app.server_settings.invites.role"),
                            &self.rbac.binding_role_select,
                            creating_binding,
                            t!("app.common.search_role"),
                            true,
                            cx,
                        ))
                        .child(setting_select_row(
                            t!("app.server_settings.rbac.scope_type"),
                            &self.rbac.binding_scope_select,
                            creating_binding,
                            t!("app.common.search_scope"),
                            true,
                            cx,
                        ))
                        .child(
                            h_flex()
                                .w_full()
                                .justify_end()
                                .pt_3()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child({
                                    let on_assign = cx.listener(|this, _, window, cx| {
                                        let Some(uid) = this.rbac.binding_user_id else {
                                            return;
                                        };
                                        let key = this.rbac.binding_role_key.clone();
                                        let scope = this.rbac.binding_scope;
                                        let store = this.store.clone();
                                        with_store(&store, cx, |s, cx| {
                                            s.create_binding(uid, &key, scope, false, window, cx);
                                        });
                                    });
                                    hover_labeled_button(
                                        "bind-assign-btn",
                                        HoverButtonKind::Primary,
                                        IconName::Plus,
                                        t!("app.server_settings.rbac.add_binding"),
                                        Size::Medium,
                                        creating_binding,
                                        move |btn| btn.on_click(on_assign),
                                    )
                                }),
                        ),
                ),
            )
            .child(
                GroupBox::new().id("rbac-bindings-list").outline().child(
                    match (bindings, bindings_err) {
                        (None, Some(err)) => {
                            let retry_store = store.clone();
                            render_resource_error(
                                "bindings-load-error",
                                &err,
                                move |_, cx| {
                                    with_store(&retry_store, cx, |s, cx| s.retry_bindings(cx));
                                },
                                cx,
                            )
                            .into_any_element()
                        }
                        (None, None) => render_list_skeleton(4, false, cx).into_any_element(),
                        (Some(bindings), _) => v_flex()
                            .w_full()
                            .children(bindings.into_iter().enumerate().map(|(idx, binding)| {
                                let bid = binding.id;
                                let user_name = users_by_id
                                    .get(&binding.user_id)
                                    .map(|u| u.nickname.clone())
                                    .unwrap_or_else(|| binding.user_id.to_string());
                                let scope_label = format_scope(snap, binding.scope);
                                let is_owner_binding = binding.role_key == "owner";
                                let deleting =
                                    store.read(cx).is_pending(&PendingOp::DeleteBinding(bid));

                                h_flex()
                                    .w_full()
                                    .gap_4()
                                    .justify_between()
                                    .items_center()
                                    .when(idx > 0, |row| {
                                        row.mt_3()
                                            .pt_3()
                                            .border_t_1()
                                            .border_color(cx.theme().border)
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .line_height(ui_rem(20.))
                                            .truncate()
                                            .text_sm()
                                            .font_semibold()
                                            .child(user_name),
                                    )
                                    .child(
                                        h_flex()
                                            .w(ui_rem(136.))
                                            .flex_shrink_0()
                                            .items_center()
                                            .child(accent_tag(binding.role_key.clone())),
                                    )
                                    .child(
                                        h_flex()
                                            .w(ui_rem(184.))
                                            .flex_shrink_0()
                                            .items_center()
                                            .child(secondary_tag(scope_label)),
                                    )
                                    .child(
                                        hover_button(
                                            ("bind-del", bid.raw() as u64),
                                            HoverButtonKind::DangerOutline,
                                            {
                                                let store = store.clone();
                                                move |btn| {
                                                    btn.small()
                                                        .flex_shrink_0()
                                                        .icon(Icon::new(IconName::Trash))
                                                        .on_click(move |_, window, cx| {
                                                            with_store(&store, cx, |s, cx| {
                                                                s.delete_binding(bid, window, cx);
                                                            });
                                                        })
                                                }
                                            },
                                        )
                                        .loading(deleting)
                                        .disabled(is_owner_binding),
                                    )
                            }))
                            .into_any_element(),
                    },
                ),
            )
    }

    // Renders the Scope Permission Config matrix with searchable scope Select, inheritance banner, and reset.
    pub(super) fn render_config_matrix_subtab(
        &mut self,
        snap: &ServerSnapshot,
        store: &Entity<AppStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale_tag = store.read(cx).locale().code();
        self.rbac
            .sync_config_scope_dropdown(snap, locale_tag, window, cx);

        let scope = self.rbac.config_scope;
        store.update(cx, |s, cx| s.ensure_permission_config(scope, cx));
        let cfg_res = store.read(cx).permission_config_resource(scope).cloned();
        let cfg_view = cfg_res.as_ref().and_then(|res| res.data().cloned());
        let cfg_err = cfg_res.as_ref().and_then(|res| res.error().cloned());
        let saving_cfg = store
            .read(cx)
            .is_pending(&PendingOp::PermissionConfigMutate(scope));

        if let Some(err) = cfg_err
            && cfg_view.is_none()
        {
            let retry_store = store.clone();
            return v_flex()
                .w_full()
                .gap_4()
                .child(GroupBox::new().id("rbac-cfg-scope-box").outline().child(
                    setting_select_row(
                        t!("app.server_settings.rbac.scope_type"),
                        &self.rbac.config_scope_select,
                        false,
                        t!("app.common.search_scope"),
                        false,
                        cx,
                    ),
                ))
                .child(GroupBox::new().id("rbac-cfg-error-box").outline().child(
                    render_resource_error(
                        "rbac-cfg-load-error",
                        &err,
                        move |_, cx| {
                            with_store(&retry_store, cx, |s, cx| {
                                s.retry_permission_config(scope, cx);
                            });
                        },
                        cx,
                    ),
                ))
                .into_any_element();
        }

        let Some(cfg_view) = cfg_view else {
            return v_flex()
                .w_full()
                .gap_4()
                .child(
                    GroupBox::new().id("rbac-cfg-scope-box").outline().child(
                        v_flex()
                            .w_full()
                            .gap_3()
                            .child(setting_select_row(
                                t!("app.server_settings.rbac.scope_type"),
                                &self.rbac.config_scope_select,
                                false,
                                t!("app.common.search_scope"),
                                false,
                                cx,
                            ))
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .gap_4()
                                    .pt_3()
                                    .border_t_1()
                                    .border_color(cx.theme().border)
                                    .child(
                                        Skeleton::new()
                                            .secondary()
                                            .w(ui_rem(210.))
                                            .h(ui_rem(14.))
                                            .rounded_sm(),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                Skeleton::new()
                                                    .w(ui_rem(110.))
                                                    .h(ui_rem(32.))
                                                    .rounded_md(),
                                            )
                                            .child(
                                                Skeleton::new()
                                                    .w(ui_rem(72.))
                                                    .h(ui_rem(32.))
                                                    .rounded_md(),
                                            ),
                                    ),
                            ),
                    ),
                )
                .child(GroupBox::new().id("rbac-cfg-matrix-box").outline().child(
                    v_flex().w_full().children((0..3).map(|r_idx| {
                        v_flex()
                            .w_full()
                            .gap_3()
                            .when(r_idx > 0, |sec| {
                                sec.mt_4()
                                    .pt_4()
                                    .border_t_1()
                                    .border_color(cx.theme().border)
                            })
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Skeleton::new().w(ui_rem(116.)).h(ui_rem(16.)).rounded_sm(),
                                    )
                                    .child(
                                        Skeleton::new()
                                            .secondary()
                                            .w(ui_rem(58.))
                                            .h(ui_rem(18.))
                                            .rounded_md(),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap_x_4()
                                    .gap_y_2()
                                    .children((0..8).map(|_| {
                                        Skeleton::new()
                                            .secondary()
                                            .w(ui_rem(124.))
                                            .h(ui_rem(18.))
                                            .rounded_sm()
                                    })),
                            )
                    })),
                ))
                .into_any_element();
        };

        let hydrate_key = format!("{scope:?}:{}", cfg_view.etag);
        if self.rbac.config_hydrated_key != hydrate_key {
            self.rbac.config_hydrated_key = hydrate_key;
            self.rbac.config_draft = cfg_view.effective.clone();
        }

        let is_local = cfg_view.local.is_some();
        let allowed_perms = Permission::allowed_at_scope(scope.scope_type);
        let roles = snap.sorted_roles();
        let etag = cfg_view.etag.clone();
        let is_server_scope = scope.scope_type == ScopeType::Server;

        v_flex()
            .w_full()
            .gap_4()
            .child(
                GroupBox::new().id("rbac-cfg-scope-box").outline().child(
                    v_flex()
                        .w_full()
                        .gap_3()
                        .child(setting_select_row(
                            t!("app.server_settings.rbac.scope_type"),
                            &self.rbac.config_scope_select,
                            saving_cfg,
                            t!("app.common.search_scope"),
                            false,
                            cx,
                        ))
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .gap_4()
                                .pt_3()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(if is_local {
                                            cx.theme().primary
                                        } else {
                                            cx.theme().muted_foreground
                                        })
                                        .child(if is_local {
                                            t!("app.server_settings.rbac.config_local")
                                        } else {
                                            t!("app.server_settings.rbac.config_inheriting")
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .gap_2()
                                        .child(
                                            hover_button(
                                                "cfg-reset-btn",
                                                HoverButtonKind::Outline,
                                                {
                                                    let store = store.clone();
                                                    let etag = etag.clone();
                                                    move |btn| {
                                                        btn.label(if is_server_scope {
                                                            t!("app.server_settings.rbac.reset_to_default")
                                                        } else {
                                                            t!("app.server_settings.rbac.reset_to_inherit")
                                                        })
                                                        .on_click(move |_, window, cx| {
                                                            with_store(&store, cx, |s, cx| {
                                                                s.reset_permission_config(
                                                                    scope, &etag, window, cx,
                                                                );
                                                            });
                                                        })
                                                    }
                                                },
                                            )
                                            .disabled(
                                                (!is_server_scope && !is_local) || saving_cfg,
                                            ),
                                        )
                                        .child({
                                            let on_save = cx.listener({
                                                let etag = etag.clone();
                                                move |this, _, window, cx| {
                                                    let draft = this.rbac.config_draft.clone();
                                                    let store = this.store.clone();
                                                    let etag = etag.clone();
                                                    with_store(&store, cx, |s, cx| {
                                                        s.update_permission_config(
                                                            scope, &etag, draft, window, cx,
                                                        );
                                                    });
                                                }
                                            });
                                            hover_button(
                                                "cfg-save-btn",
                                                HoverButtonKind::Primary,
                                                move |btn| {
                                                    btn.label(t!("app.common.save"))
                                                        .on_click(on_save)
                                                },
                                            )
                                            .loading(saving_cfg)
                                        }),
                                ),
                        ),
                ),
            )
            .child(GroupBox::new().id("rbac-cfg-matrix-box").outline().child(
                v_flex().w_full().children({
                    let self_rank = snap.self_server_rank();
                    let is_owner = snap.is_owner();
                    roles.into_iter().enumerate().map(move |(r_idx, role)| {
                        let role_key = role.key.clone();
                        let is_owner_row = role.key == "owner";
                        let rank_locked = role.immutable || (!is_owner && role.rank >= self_rank);
                        let granted = self
                            .rbac
                            .config_draft
                            .get(&role_key)
                            .cloned()
                            .unwrap_or_default();

                        v_flex()
                            .w_full()
                            .gap_2p5()
                            .when(r_idx > 0, |sec| {
                                sec.mt_4()
                                    .pt_4()
                                    .border_t_1()
                                    .border_color(cx.theme().border)
                            })
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .child(role.display_name.clone()),
                                    )
                                    .child(secondary_tag(role_key.clone()))
                                    .when(is_owner_row, |r| r.child(warning_tag("*"))),
                            )
                            .when(!is_owner_row, |card| {
                                card.child(h_flex().flex_wrap().gap_x_4().gap_y_2().children(
                                    allowed_perms.iter().enumerate().map(|(p_idx, &perm)| {
                                        let checked = granted.contains(&perm);
                                        let can_grant = snap.has_server_perm(perm);
                                        let role_key = role_key.clone();
                                        Checkbox::new(("cfg-perm", (r_idx * 100 + p_idx) as u64))
                                            .checked(checked)
                                            .disabled(rank_locked || !can_grant || saving_cfg)
                                            .label(localized_permission_label(perm))
                                            .on_change(cx.listener(move |this, val, _, cx| {
                                                let entry = this
                                                    .rbac
                                                    .config_draft
                                                    .entry(role_key.clone())
                                                    .or_default();
                                                if *val {
                                                    entry.insert(perm);
                                                } else {
                                                    entry.remove(&perm);
                                                }
                                                cx.notify();
                                            }))
                                    }),
                                ))
                            })
                    })
                }),
            ))
            .into_any_element()
    }

    // Renders the Owner-only ownership transfer danger zone with a searchable candidate Select.
    pub(super) fn render_owner_transfer_subtab(
        &mut self,
        snap: &ServerSnapshot,
        store: &Entity<AppStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        store.update(cx, |s, cx| s.ensure_users(cx));
        let users_res = store.read(cx).users_resource().clone();
        if let Some(err) = users_res.error()
            && users_res.data().is_none()
        {
            let retry_store = store.clone();
            return GroupBox::new()
                .id("owner-transfer-box")
                .outline()
                .child(render_resource_error(
                    "owner-transfer-users-error",
                    err,
                    move |_, cx| {
                        with_store(&retry_store, cx, |s, cx| s.retry_users(cx));
                    },
                    cx,
                ))
                .into_any_element();
        }
        let Some(users) = users_res.data().cloned() else {
            return GroupBox::new()
                .id("owner-transfer-box")
                .outline()
                .child(render_list_skeleton(2, false, cx))
                .into_any_element();
        };
        self.rbac.sync_transfer_dropdown(snap, &users, window, cx);
        let transferring = store.read(cx).is_pending(&PendingOp::TransferOwnership);

        GroupBox::new()
            .id("owner-transfer-box")
            .outline()
            .child(
                v_flex()
                    .w_full()
                    .gap_4()
                    .child(setting_select_row(
                        t!("app.server_settings.rbac.transfer_target"),
                        &self.rbac.transfer_target_select,
                        transferring,
                        t!("app.common.search_member"),
                        false,
                        cx,
                    ))
                    .child(
                        div()
                            .w_full()
                            .pt_4()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child({
                                let transfer_disabled = self.rbac.transfer_target_id.is_none();
                                let on_transfer = cx.listener({
                                    let target_label =
                                        self.rbac.transfer_target_id.and_then(|uid| {
                                            users.iter().find(|u| u.id == uid).map(|u| {
                                                format!("{} (@{})", u.nickname, u.username)
                                            })
                                        });
                                    move |this, _, window, cx| {
                                        let Some(target) = this.rbac.transfer_target_id else {
                                            return;
                                        };
                                        let store = this.store.clone();
                                        let store_confirm = store.clone();
                                        open_confirm_dialog(
                                            store,
                                            PendingOp::TransferOwnership,
                                            "confirm-transfer-owner",
                                            t!("app.confirm.transfer_ownership_title"),
                                            target_label.clone().map(SharedString::from),
                                            t!("app.confirm.transfer_ownership_desc"),
                                            t!("app.server_settings.rbac.transfer_submit"),
                                            move |window, cx| {
                                                with_store(&store_confirm, cx, |s, cx| {
                                                    s.transfer_ownership(target, true, window, cx);
                                                });
                                            },
                                            window,
                                            cx,
                                        );
                                    }
                                });
                                setting_item_row(
                                    t!("app.server_settings.rbac.transfer_submit"),
                                    Some(t!("app.server_settings.rbac.transfer_warning").into()),
                                    false,
                                    hover_button(
                                        "owner-transfer-confirm",
                                        HoverButtonKind::Danger,
                                        move |btn| {
                                            btn.flex_shrink_0()
                                                .label(t!(
                                                    "app.server_settings.rbac.transfer_submit"
                                                ))
                                                .on_click(on_transfer)
                                        },
                                    )
                                    .loading(transferring)
                                    .disabled(transfer_disabled),
                                    cx,
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}
