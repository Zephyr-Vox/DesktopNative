//! RBAC roles, scoped bindings, permission configuration matrix, and owner transfer.

use crate::app::{AppStore, PendingOp, with_store};
use crate::model::*;
use crate::ui::common::{
    IconLabel, accent_tag, labeled_button, labeled_button_loading, render_list_skeleton,
    secondary_tag, warning_tag,
};
use crate::ui::dialogs::{
    dialog_field, dialog_form, open_confirm_dialog, standard_dialog, standard_dialog_footer_loading,
};
use crate::ui::select_items::{
    MemberOption, RoleOption, ScopeOption, build_member_options_from_details,
    build_member_options_from_summaries, build_role_options, build_scope_groups, scope_sync_key,
};
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::tokens::{SETTINGS_SELECT_MENU_MAX_HEIGHT, setting_item_row, tabular_numerals};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    checkbox::Checkbox,
    group_box::{GroupBox, GroupBoxVariants as _},
    h_flex,
    input::{Input, InputState},
    select::{SearchableVec, Select, SelectEvent, SelectGroup, SelectState},
    skeleton::Skeleton,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, SharedString, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use rust_i18n::t;
use std::collections::{BTreeMap, BTreeSet};

/// Persistent sub-view state for the Roles & Permissions tab.
pub struct RbacTabState {
    /// Active sub-tab (`0=Roles`, `1=Bindings`, `2=Matrix`, `3=Owner Transfer`).
    pub sub_tab: usize,
    /// Selected user for assigning a new role binding.
    pub binding_user_id: Option<SnowflakeId>,
    /// Searchable member dropdown for assigning a new role binding.
    pub binding_user_select: Entity<SelectState<SearchableVec<MemberOption>>>,
    binding_user_sync_key: String,
    /// Selected role key for assigning a new role binding.
    pub binding_role_key: String,
    /// Searchable role dropdown for assigning a new role binding.
    pub binding_role_select: Entity<SelectState<SearchableVec<RoleOption>>>,
    binding_role_sync_key: String,
    /// Selected scope for assigning a new role binding.
    pub binding_scope: ScopeRef,
    /// Searchable scope dropdown for assigning a new role binding.
    pub binding_scope_select: Entity<SelectState<SearchableVec<SelectGroup<ScopeOption>>>>,
    binding_scope_sync_key: String,
    /// Selected scope for viewing/editing the permission matrix.
    pub config_scope: ScopeRef,
    /// Searchable scope dropdown for the permission matrix.
    pub config_scope_select: Entity<SelectState<SearchableVec<SelectGroup<ScopeOption>>>>,
    config_scope_sync_key: String,
    /// Editable draft permission matrix for `config_scope`.
    pub config_draft: BTreeMap<String, BTreeSet<Permission>>,
    /// Tracks `(scope, etag)` currently hydrated into `config_draft`.
    pub config_hydrated_key: String,
    /// Selected target user for ownership transfer.
    pub transfer_target_id: Option<SnowflakeId>,
    /// Searchable member dropdown for ownership transfer.
    pub transfer_target_select: Entity<SelectState<SearchableVec<MemberOption>>>,
    transfer_target_sync_key: String,
    _subs: Vec<Subscription>,
}

impl RbacTabState {
    /// Creates initial RBAC tab form states and searchable dropdown subscriptions.
    pub fn new(window: &mut Window, cx: &mut Context<ServerSettingsView>) -> Self {
        let binding_user_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let binding_role_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let binding_scope_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let config_scope_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let transfer_target_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });

        let subs = vec![
            cx.subscribe_in(
                &binding_user_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<MemberOption>>, _, cx| {
                    if let SelectEvent::Confirm(Some(uid)) = event {
                        this.rbac.binding_user_id = Some(*uid);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &binding_role_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<RoleOption>>, _, cx| {
                    if let SelectEvent::Confirm(Some(key)) = event {
                        this.rbac.binding_role_key = key.clone();
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &binding_scope_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<SelectGroup<ScopeOption>>>, _, cx| {
                    if let SelectEvent::Confirm(Some(scope)) = event {
                        this.rbac.binding_scope = *scope;
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &config_scope_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<SelectGroup<ScopeOption>>>, _, cx| {
                    if let SelectEvent::Confirm(Some(scope)) = event {
                        this.rbac.config_scope = *scope;
                        this.rbac.config_hydrated_key.clear();
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &transfer_target_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<MemberOption>>, _, cx| {
                    if let SelectEvent::Confirm(Some(uid)) = event {
                        this.rbac.transfer_target_id = Some(*uid);
                        cx.notify();
                    }
                },
            ),
        ];

        Self {
            sub_tab: 0,
            binding_user_id: None,
            binding_user_select,
            binding_user_sync_key: String::new(),
            binding_role_key: "moderator".into(),
            binding_role_select,
            binding_role_sync_key: String::new(),
            binding_scope: ScopeRef::server(),
            binding_scope_select,
            binding_scope_sync_key: String::new(),
            config_scope: ScopeRef::server(),
            config_scope_select,
            config_scope_sync_key: String::new(),
            config_draft: BTreeMap::new(),
            config_hydrated_key: String::new(),
            transfer_target_id: None,
            transfer_target_select,
            transfer_target_sync_key: String::new(),
            _subs: subs,
        }
    }

    // Keeps Role Assignments dropdowns synced with the latest snapshot users, roles, and scopes.
    fn sync_binding_dropdowns(
        &mut self,
        snap: &ServerSnapshot,
        locale_tag: &str,
        window: &mut Window,
        cx: &mut Context<ServerSettingsView>,
    ) {
        let mut user_key = String::new();
        for u in &snap.users {
            user_key.push_str(&u.id.to_string());
            user_key.push(':');
            user_key.push_str(&u.nickname);
            user_key.push('|');
        }
        if self.binding_user_sync_key != user_key {
            self.binding_user_sync_key = user_key;
            if self.binding_user_id.is_none()
                || !snap
                    .users
                    .iter()
                    .any(|u| Some(u.id) == self.binding_user_id)
            {
                self.binding_user_id = snap
                    .users
                    .iter()
                    .find(|u| u.id != snap.self_state.id)
                    .or_else(|| snap.users.first())
                    .map(|u| u.id);
            }
            let options = build_member_options_from_summaries(&snap.users, None);
            let selected = self.binding_user_id;
            self.binding_user_select.update(cx, |state, cx| {
                state.set_items(options, window, cx);
                if let Some(uid) = selected {
                    state.set_selected_value(&uid, window, cx);
                }
            });
        }

        let self_rank = snap.self_server_rank();
        let assignable: Vec<&Role> = snap
            .sorted_roles()
            .into_iter()
            .filter(|r| r.key != "owner" && r.rank < self_rank)
            .collect();
        let mut role_key_sig = format!("{self_rank}:");
        for role in &assignable {
            role_key_sig.push_str(&role.key);
            role_key_sig.push(':');
            role_key_sig.push_str(&role.display_name);
            role_key_sig.push('|');
        }
        if self.binding_role_sync_key != role_key_sig {
            self.binding_role_sync_key = role_key_sig;
            if !assignable.iter().any(|r| r.key == self.binding_role_key)
                && let Some(first) = assignable.first()
            {
                self.binding_role_key = first.key.clone();
            }
            let selected = self.binding_role_key.clone();
            let options = build_role_options(assignable);
            self.binding_role_select.update(cx, |state, cx| {
                state.set_items(options, window, cx);
                state.set_selected_value(&selected, window, cx);
            });
        }

        let scope_key = scope_sync_key(snap, locale_tag);
        if self.binding_scope_sync_key != scope_key {
            self.binding_scope_sync_key = scope_key;
            let groups = build_scope_groups(snap);
            let selected = self.binding_scope;
            self.binding_scope_select.update(cx, |state, cx| {
                state.set_items(groups, window, cx);
                state.set_selected_value(&selected, window, cx);
            });
        }
    }

    // Keeps Permission Matrix scope dropdown synced with server topology and locale.
    fn sync_config_scope_dropdown(
        &mut self,
        snap: &ServerSnapshot,
        locale_tag: &str,
        window: &mut Window,
        cx: &mut Context<ServerSettingsView>,
    ) {
        let key = scope_sync_key(snap, locale_tag);
        if self.config_scope_sync_key == key {
            return;
        }
        self.config_scope_sync_key = key;
        let groups = build_scope_groups(snap);
        let selected = self.config_scope;
        self.config_scope_select.update(cx, |state, cx| {
            state.set_items(groups, window, cx);
            state.set_selected_value(&selected, window, cx);
        });
    }

    // Keeps Transfer Ownership candidate dropdown synced with eligible non-banned users.
    fn sync_transfer_dropdown(
        &mut self,
        snap: &ServerSnapshot,
        users: &[UserDetail],
        window: &mut Window,
        cx: &mut Context<ServerSettingsView>,
    ) {
        let mut key = String::new();
        for u in users {
            if u.id != snap.self_state.id && !u.banned {
                key.push_str(&u.id.to_string());
                key.push(':');
                key.push_str(&u.nickname);
                key.push('|');
            }
        }
        if self.transfer_target_sync_key == key {
            return;
        }
        self.transfer_target_sync_key = key;
        let candidates: Vec<&UserDetail> = users
            .iter()
            .filter(|u| u.id != snap.self_state.id && !u.banned)
            .collect();
        if !candidates
            .iter()
            .any(|u| Some(u.id) == self.transfer_target_id)
        {
            self.transfer_target_id = candidates.first().map(|u| u.id);
        }
        let options = build_member_options_from_details(users, Some(snap.self_state.id), true);
        let selected = self.transfer_target_id;
        self.transfer_target_select.update(cx, |state, cx| {
            state.set_items(options, window, cx);
            if let Some(uid) = selected {
                state.set_selected_value(&uid, window, cx);
            }
        });
    }
}

impl ServerSettingsView {
    /// Renders the Roles & Permissions tab (`role.manage` and Owner transfer).
    pub(crate) fn render_rbac_tab(
        &mut self,
        snap: &ServerSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_owner = snap.is_owner();
        let store = self.store.clone();

        v_flex()
            .w_full()
            .gap_4()
            .child(
                TabBar::new("rbac-sub-tabs")
                    .underline()
                    .selected_index(self.rbac.sub_tab)
                    .on_click(cx.listener(|this, idx, _, cx| {
                        this.rbac.sub_tab = *idx;
                        cx.notify();
                    }))
                    .child(Tab::new().label(t!("app.server_settings.rbac.sub_roles")))
                    .child(Tab::new().label(t!("app.server_settings.rbac.sub_bindings")))
                    .child(Tab::new().label(t!("app.server_settings.rbac.sub_config")))
                    .when(is_owner, |bar| {
                        bar.child(Tab::new().label(t!("app.server_settings.rbac.sub_transfer")))
                    }),
            )
            .child(match self.rbac.sub_tab {
                0 => self
                    .render_roles_subtab(snap, &store, cx)
                    .into_any_element(),
                1 => self
                    .render_bindings_subtab(snap, &store, window, cx)
                    .into_any_element(),
                2 => self
                    .render_config_matrix_subtab(snap, &store, window, cx)
                    .into_any_element(),
                3 if is_owner => self
                    .render_owner_transfer_subtab(snap, &store, window, cx)
                    .into_any_element(),
                _ => div().into_any_element(),
            })
    }

    // Renders roles sorted by descending rank inside one outlined GroupBox with
    // standardized native Dialog modals for creating and editing roles.
    fn render_roles_subtab(
        &self,
        snap: &ServerSnapshot,
        store: &Entity<AppStore>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let self_rank = snap.self_server_rank();
        let is_owner = snap.is_owner();
        let roles = snap.sorted_roles();
        let (locked, editable): (Vec<&Role>, Vec<&Role>) =
            roles.into_iter().partition(|role| role.rank >= self_rank);
        let has_locked = !locked.is_empty();
        let has_editable = !editable.is_empty();

        v_flex()
            .w_full()
            .gap_4()
            .child(
                h_flex().w_full().justify_end().child(
                    labeled_button(
                        "rbac-create-role-btn",
                        IconName::Plus,
                        t!("app.server_settings.rbac.new_role"),
                        Size::Medium,
                    )
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_create_role_dialog(window, cx);
                    })),
                ),
            )
            .child(
                GroupBox::new().id("rbac-roles-box").outline().child(
                    v_flex()
                        .w_full()
                        .children(locked.into_iter().enumerate().map(|(idx, role)| {
                            let key = role.key.clone();
                            let display_name = role.display_name.clone();
                            let can_rename_owner = is_owner && role.key == "owner";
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
                                    h_flex().flex_1().min_w_0().items_center().child(
                                        IconLabel::new(
                                            if role.key == "owner" {
                                                IconName::Crown
                                            } else {
                                                IconName::Lock
                                            },
                                            display_name.clone(),
                                        )
                                        .small()
                                        .icon_color(cx.theme().warning)
                                        .font_semibold(),
                                    ),
                                )
                                .child(
                                    h_flex()
                                        .w(px(196.))
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1p5()
                                        .child(secondary_tag(key.clone())),
                                )
                                .child(
                                    div()
                                        .w(px(108.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .font_features(tabular_numerals())
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!(
                                            "{} {}",
                                            t!("app.server_settings.rbac.rank"),
                                            role.rank
                                        )),
                                )
                                .child(
                                    h_flex()
                                        .w(px(78.))
                                        .flex_shrink_0()
                                        .justify_start()
                                        .items_center()
                                        .when(can_rename_owner, |col| {
                                            let key_edit = key.clone();
                                            let name_edit = display_name.clone();
                                            let role_busy = store
                                                .read(cx)
                                                .is_pending(&PendingOp::RoleMutate(key.clone()));
                                            col.child(
                                                Button::new(("rbac-rename-owner", idx))
                                                    .outline()
                                                    .small()
                                                    .loading(role_busy)
                                                    .label(t!("app.common.edit"))
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.open_edit_role_dialog(
                                                                key_edit.clone(),
                                                                name_edit.clone(),
                                                                None,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                        }))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_3()
                                .when(has_locked, |row| row.mt_3())
                                .when(has_editable, |row| row.mb_3())
                                .child(div().flex_1().h(px(1.)).bg(cx.theme().warning))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(cx.theme().warning)
                                        .child(t!("app.server_settings.rbac.rank_barrier")),
                                )
                                .child(div().flex_1().h(px(1.)).bg(cx.theme().warning)),
                        )
                        .children(editable.into_iter().enumerate().map(|(idx, role)| {
                            let key = role.key.clone();
                            let display_name = role.display_name.clone();
                            let rank = role.rank;
                            let builtin = role.builtin;
                            let role_busy = store
                                .read(cx)
                                .is_pending(&PendingOp::RoleMutate(key.clone()));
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
                                    h_flex().flex_1().min_w_0().items_center().child(
                                        IconLabel::new(IconName::Shield, display_name.clone())
                                            .small()
                                            .icon_color(cx.theme().muted_foreground)
                                            .font_semibold(),
                                    ),
                                )
                                .child(
                                    h_flex()
                                        .w(px(196.))
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1p5()
                                        .child(secondary_tag(key.clone()))
                                        .when(builtin, |r| {
                                            r.child(secondary_tag(t!(
                                                "app.server_settings.rbac.builtin"
                                            )))
                                        }),
                                )
                                .child(
                                    div()
                                        .w(px(108.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .font_features(tabular_numerals())
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!(
                                            "{} {}",
                                            t!("app.server_settings.rbac.rank"),
                                            rank
                                        )),
                                )
                                .child(
                                    h_flex()
                                        .w(px(78.))
                                        .flex_shrink_0()
                                        .justify_start()
                                        .items_center()
                                        .gap_1p5()
                                        .child({
                                            let key_edit = key.clone();
                                            let name_edit = display_name.clone();
                                            Button::new(("rbac-edit-role", idx))
                                                .outline()
                                                .small()
                                                .loading(builtin && role_busy)
                                                .disabled(!builtin && role_busy)
                                                .label(t!("app.common.edit"))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_edit_role_dialog(
                                                            key_edit.clone(),
                                                            name_edit.clone(),
                                                            Some(rank),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                        })
                                        .when(!builtin, |row| {
                                            row.child(
                                                Button::new(("rbac-del-role", idx))
                                                    .danger()
                                                    .outline()
                                                    .small()
                                                    .loading(role_busy)
                                                    .icon(Icon::new(IconName::Trash))
                                                    .on_click({
                                                        let store = store.clone();
                                                        let key = key.clone();
                                                        let role_label =
                                                            format!("{} ({})", display_name, key);
                                                        move |_, window, cx| {
                                                            let store_confirm = store.clone();
                                                            let key_confirm = key.clone();
                                                            open_confirm_dialog(
                                                                store.clone(),
                                                                PendingOp::RoleMutate(key.clone()),
                                                                "confirm-del-role",
                                                                t!("app.confirm.delete_role_title"),
                                                                Some(role_label.clone().into()),
                                                                t!("app.confirm.delete_role_desc"),
                                                                t!("app.common.delete"),
                                                                move |window, cx| {
                                                                    with_store(
                                                                        &store_confirm,
                                                                        cx,
                                                                        |s, cx| {
                                                                            s.delete_role(
                                                                                &key_confirm,
                                                                                true,
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                },
                                                                window,
                                                                cx,
                                                            );
                                                        }
                                                    }),
                                            )
                                        }),
                                )
                        })),
                ),
            )
    }

    // Opens the standardized native Dialog for creating a new custom role.
    fn open_create_role_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.server_settings.rbac.role_key_placeholder").to_string())
        });
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.server_settings.rbac.display_name_placeholder").to_string())
        });
        let rank_input = cx.new(|cx| InputState::new(window, cx).default_value("200"));
        let store = self.store.clone();
        let title: SharedString = t!("app.server_settings.rbac.new_role").into();
        let desc: SharedString = t!("app.server_settings.rbac.new_role_desc").into();

        window.open_dialog(cx, move |dialog, _, cx| {
            let loading = store.read(cx).is_pending(&PendingOp::CreateRole);
            let key_save = key_input.clone();
            let name_save = name_input.clone();
            let rank_save = rank_input.clone();
            let store_save = store.clone();
            standard_dialog(
                dialog,
                title.clone(),
                Some(desc.clone()),
                dialog_form()
                    .child(dialog_field(
                        t!("app.server_settings.rbac.role_key"),
                        Input::new(&key_input).disabled(loading),
                    ))
                    .child(dialog_field(
                        t!("app.server_settings.rbac.display_name"),
                        Input::new(&name_input).disabled(loading),
                    ))
                    .child(dialog_field(
                        t!("app.server_settings.rbac.rank"),
                        Input::new(&rank_input).disabled(loading),
                    )),
            )
            .footer(standard_dialog_footer_loading(
                "rbac-create-cancel",
                "rbac-create-confirm",
                t!("app.common.create"),
                ButtonVariant::Primary,
                loading,
                move |window, cx| {
                    let key = key_save.read(cx).value();
                    let name = name_save.read(cx).value();
                    let rank = rank_save.read(cx).value().parse::<i64>().unwrap_or(100);
                    with_store(&store_save, cx, |s, cx| {
                        s.create_role(&key, &name, rank, true, window, cx);
                    });
                },
            ))
        });
    }

    // Opens the standardized native Dialog for editing a role's display name and (when non-owner) rank.
    fn open_edit_role_dialog(
        &self,
        role_key: String,
        current_name: String,
        current_rank: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.server_settings.rbac.display_name_placeholder").to_string())
                .default_value(current_name)
        });
        let rank_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(current_rank.map(|r| r.to_string()).unwrap_or_default())
        });
        let store = self.store.clone();
        let allow_rank_edit = current_rank.is_some();
        let title: SharedString = t!("app.server_settings.rbac.edit_role").into();
        let desc: SharedString = role_key.clone().into();

        window.open_dialog(cx, move |dialog, _, cx| {
            let loading = store
                .read(cx)
                .is_pending(&PendingOp::RoleMutate(role_key.clone()));
            let key_save = role_key.clone();
            let name_save = name_input.clone();
            let rank_save = rank_input.clone();
            let store_save = store.clone();
            standard_dialog(
                dialog,
                title.clone(),
                Some(desc.clone()),
                dialog_form()
                    .child(dialog_field(
                        t!("app.server_settings.rbac.display_name"),
                        Input::new(&name_input).disabled(loading),
                    ))
                    .when(allow_rank_edit, |col| {
                        col.child(dialog_field(
                            t!("app.server_settings.rbac.rank"),
                            Input::new(&rank_input).disabled(loading),
                        ))
                    }),
            )
            .footer(standard_dialog_footer_loading(
                "rbac-edit-cancel",
                "rbac-edit-confirm",
                t!("app.common.save"),
                ButtonVariant::Primary,
                loading,
                move |window, cx| {
                    let name = name_save.read(cx).value();
                    let rank = if allow_rank_edit {
                        rank_save.read(cx).value().parse::<i64>().ok()
                    } else {
                        None
                    };
                    with_store(&store_save, cx, |s, cx| {
                        s.update_role(&key_save, &name, rank, true, window, cx);
                    });
                },
            ))
        });
    }

    // Renders the Role Bindings sub-tab across server, group, and channel scopes using searchable Selects.
    fn render_bindings_subtab(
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
        let bindings = store.read(cx).bindings_resource().data().cloned();
        let creating_binding = store.read(cx).is_pending(&PendingOp::CreateBinding);

        v_flex()
            .w_full()
            .gap_4()
            .child(
                GroupBox::new().id("rbac-assign-box").outline().child(
                    v_flex()
                        .w_full()
                        .gap_3()
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .gap_4()
                                .child(
                                    div()
                                        .text_sm()
                                        .line_height(px(20.))
                                        .flex_shrink_0()
                                        .child(t!("app.server_settings.rbac.member")),
                                )
                                .child(
                                    div().w_64().flex_shrink_0().child(
                                        Select::new(&self.rbac.binding_user_select)
                                            .w_full()
                                            .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                            .disabled(creating_binding)
                                            .highlight_matches(true)
                                            .search_placeholder(
                                                t!("app.common.search_member").to_string(),
                                            ),
                                    ),
                                ),
                        )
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
                                        .text_sm()
                                        .line_height(px(20.))
                                        .flex_shrink_0()
                                        .child(t!("app.server_settings.invites.role")),
                                )
                                .child(
                                    div().w_64().flex_shrink_0().child(
                                        Select::new(&self.rbac.binding_role_select)
                                            .w_full()
                                            .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                            .disabled(creating_binding)
                                            .highlight_matches(true)
                                            .search_placeholder(
                                                t!("app.common.search_role").to_string(),
                                            ),
                                    ),
                                ),
                        )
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
                                        .text_sm()
                                        .line_height(px(20.))
                                        .flex_shrink_0()
                                        .child(t!("app.server_settings.rbac.scope_type")),
                                )
                                .child(
                                    div().w_64().flex_shrink_0().child(
                                        Select::new(&self.rbac.binding_scope_select)
                                            .w_full()
                                            .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                            .disabled(creating_binding)
                                            .highlight_matches(true)
                                            .search_placeholder(
                                                t!("app.common.search_scope").to_string(),
                                            ),
                                    ),
                                ),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .justify_end()
                                .pt_3()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child(
                                    labeled_button_loading(
                                        "bind-assign-btn",
                                        IconName::Plus,
                                        t!("app.server_settings.rbac.add_binding"),
                                        Size::Medium,
                                        creating_binding,
                                    )
                                    .primary()
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            let Some(uid) = this.rbac.binding_user_id else {
                                                return;
                                            };
                                            let key = this.rbac.binding_role_key.clone();
                                            let scope = this.rbac.binding_scope;
                                            let store = this.store.clone();
                                            with_store(&store, cx, |s, cx| {
                                                s.create_binding(
                                                    uid, &key, scope, false, window, cx,
                                                );
                                            });
                                        },
                                    )),
                                ),
                        ),
                ),
            )
            .child(
                GroupBox::new()
                    .id("rbac-bindings-list")
                    .outline()
                    .child(match bindings {
                        None => render_list_skeleton(4, false, cx).into_any_element(),
                        Some(bindings) => v_flex()
                            .w_full()
                            .children(bindings.into_iter().enumerate().map(|(idx, binding)| {
                                let bid = binding.id;
                                let user_name = snap
                                    .user_by_id(binding.user_id)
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
                                            .line_height(px(20.))
                                            .truncate()
                                            .text_sm()
                                            .font_semibold()
                                            .child(user_name),
                                    )
                                    .child(
                                        h_flex()
                                            .w(px(136.))
                                            .flex_shrink_0()
                                            .items_center()
                                            .child(accent_tag(binding.role_key.clone())),
                                    )
                                    .child(
                                        h_flex()
                                            .w(px(184.))
                                            .flex_shrink_0()
                                            .items_center()
                                            .child(secondary_tag(scope_label)),
                                    )
                                    .child(
                                        Button::new(("bind-del", bid.raw() as u64))
                                            .danger()
                                            .outline()
                                            .small()
                                            .flex_shrink_0()
                                            .loading(deleting)
                                            .disabled(is_owner_binding)
                                            .icon(Icon::new(IconName::Trash))
                                            .on_click({
                                                let store = store.clone();
                                                move |_, window, cx| {
                                                    with_store(&store, cx, |s, cx| {
                                                        s.delete_binding(bid, window, cx);
                                                    });
                                                }
                                            }),
                                    )
                            }))
                            .into_any_element(),
                    }),
            )
    }

    // Renders the Scope Permission Config matrix with searchable scope Select, inheritance banner, and reset.
    fn render_config_matrix_subtab(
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
        let cfg_view = store
            .read(cx)
            .permission_config_resource(scope)
            .and_then(|res| res.data().cloned());
        let saving_cfg = store
            .read(cx)
            .is_pending(&PendingOp::PermissionConfigMutate(scope));

        let Some(cfg_view) = cfg_view else {
            return v_flex()
                .w_full()
                .gap_4()
                .child(
                    GroupBox::new().id("rbac-cfg-scope-box").outline().child(
                        v_flex()
                            .w_full()
                            .gap_3()
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .gap_4()
                                    .child(
                                        div()
                                            .text_sm()
                                            .line_height(px(20.))
                                            .flex_shrink_0()
                                            .child(t!("app.server_settings.rbac.scope_type")),
                                    )
                                    .child(
                                        div().w_64().flex_shrink_0().child(
                                            Select::new(&self.rbac.config_scope_select)
                                                .w_full()
                                                .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                                .highlight_matches(true)
                                                .search_placeholder(
                                                    t!("app.common.search_scope").to_string(),
                                                ),
                                        ),
                                    ),
                            )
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
                                            .w(px(210.))
                                            .h(px(14.))
                                            .rounded_sm(),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                Skeleton::new().w(px(110.)).h(px(32.)).rounded_md(),
                                            )
                                            .child(
                                                Skeleton::new().w(px(72.)).h(px(32.)).rounded_md(),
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
                                    .child(Skeleton::new().w(px(116.)).h(px(16.)).rounded_sm())
                                    .child(
                                        Skeleton::new()
                                            .secondary()
                                            .w(px(58.))
                                            .h(px(18.))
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
                                            .w(px(124.))
                                            .h(px(18.))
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
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .gap_4()
                                .child(
                                    div()
                                        .text_sm()
                                        .line_height(px(20.))
                                        .flex_shrink_0()
                                        .child(t!("app.server_settings.rbac.scope_type")),
                                )
                                .child(
                                    div().w_64().flex_shrink_0().child(
                                        Select::new(&self.rbac.config_scope_select)
                                            .w_full()
                                            .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                            .disabled(saving_cfg)
                                            .highlight_matches(true)
                                            .search_placeholder(
                                                t!("app.common.search_scope").to_string(),
                                            ),
                                    ),
                                ),
                        )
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
                                            Button::new("cfg-reset-btn")
                                                .outline()
                                                .disabled(
                                                    (!is_server_scope && !is_local) || saving_cfg,
                                                )
                                                .label(if is_server_scope {
                                                    t!("app.server_settings.rbac.reset_to_default")
                                                } else {
                                                    t!("app.server_settings.rbac.reset_to_inherit")
                                                })
                                                .on_click({
                                                    let store = store.clone();
                                                    let etag = etag.clone();
                                                    move |_, window, cx| {
                                                        with_store(&store, cx, |s, cx| {
                                                            s.reset_permission_config(
                                                                scope, &etag, window, cx,
                                                            );
                                                        });
                                                    }
                                                }),
                                        )
                                        .child(
                                            Button::new("cfg-save-btn")
                                                .primary()
                                                .loading(saving_cfg)
                                                .label(t!("app.common.save"))
                                                .on_click(cx.listener({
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
                                                })),
                                        ),
                                ),
                        ),
                ),
            )
            .child(
                GroupBox::new().id("rbac-cfg-matrix-box").outline().child(
                    v_flex()
                        .w_full()
                        .children(roles.into_iter().enumerate().map(|(r_idx, role)| {
                            let role_key = role.key.clone();
                            let is_owner_row = role.key == "owner";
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
                                            Checkbox::new((
                                                "cfg-perm",
                                                (r_idx * 100 + p_idx) as u64,
                                            ))
                                            .checked(checked)
                                            .disabled(!can_grant || saving_cfg)
                                            .label(perm.as_str())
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
                        })),
                ),
            )
            .into_any_element()
    }

    // Renders the Owner-only ownership transfer danger zone with a searchable candidate Select.
    fn render_owner_transfer_subtab(
        &mut self,
        snap: &ServerSnapshot,
        store: &Entity<AppStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        store.update(cx, |s, cx| s.ensure_users(cx));
        let Some(users) = store.read(cx).users_resource().data().cloned() else {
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
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap_4()
                            .child(
                                div()
                                    .text_sm()
                                    .line_height(px(20.))
                                    .flex_shrink_0()
                                    .child(t!("app.server_settings.rbac.transfer_target")),
                            )
                            .child(
                                div().w_64().flex_shrink_0().child(
                                    Select::new(&self.rbac.transfer_target_select)
                                        .w_full()
                                        .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                        .disabled(transferring)
                                        .highlight_matches(true)
                                        .search_placeholder(
                                            t!("app.common.search_member").to_string(),
                                        ),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .pt_4()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(setting_item_row(
                                t!("app.server_settings.rbac.transfer_submit"),
                                Some(t!("app.server_settings.rbac.transfer_warning").into()),
                                false,
                                Button::new("owner-transfer-confirm")
                                    .danger()
                                    .flex_shrink_0()
                                    .loading(transferring)
                                    .disabled(self.rbac.transfer_target_id.is_none())
                                    .label(t!("app.server_settings.rbac.transfer_submit"))
                                    .on_click(cx.listener({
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
                                                        s.transfer_ownership(
                                                            target, true, window, cx,
                                                        );
                                                    });
                                                },
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }
}

/// Formats a [`ScopeRef`] into a concise localized scope tag.
pub fn format_scope(snap: &ServerSnapshot, scope: ScopeRef) -> String {
    match scope.scope_type {
        ScopeType::Server => t!("app.server_settings.rbac.scope_server").to_string(),
        ScopeType::Group => scope
            .id
            .and_then(|id| snap.group_by_id(id))
            .map(|g| format!("{}: {}", t!("app.server_settings.rbac.scope_group"), g.name))
            .unwrap_or_else(|| t!("app.server_settings.rbac.scope_group").to_string()),
        ScopeType::Channel => scope
            .id
            .and_then(|id| snap.channel_by_id(id))
            .map(|c| {
                format!(
                    "{}: {}",
                    t!("app.server_settings.rbac.scope_channel"),
                    c.name
                )
            })
            .unwrap_or_else(|| t!("app.server_settings.rbac.scope_channel").to_string()),
    }
}
