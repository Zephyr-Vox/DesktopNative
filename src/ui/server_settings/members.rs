//! Members management table and Invites management panels inside Server Settings.

use crate::app::{AppStore, PendingOp, with_store};
use crate::ui::components::{
    HoverButtonKind, accent_tag, danger_tag, format_relative_expiry, hover_button,
    hover_labeled_button, render_list_skeleton, render_resource_error, secondary_tag,
    setting_divided_row, setting_select_row, user_avatar,
};
use crate::ui::dialogs::{
    open_confirm_dialog, open_rename_member_dialog, open_reset_password_dialog,
};
use crate::ui::select_items::{RoleOption, build_role_options};
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::tokens::{modal_body_text, modal_heading, tabular_numerals, ui_px, ui_rem};
use client_core::model::*;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, StyledExt as _, WindowExt as _,
    group_box::{GroupBox, GroupBoxVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    scroll::ScrollableElement as _,
    select::{SearchableVec, SelectEvent, SelectState},
    spinner::Spinner,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _,
};
use rust_i18n::t;

/// Persistent form inputs for the Members and Invites tabs.
pub struct MembersInvitesState {
    /// Active sub-tab inside Members (`0 = Members`, `1 = Server Mutes`).
    pub sub_tab: usize,
    /// Search input filtering the server member management table.
    pub search_input: Entity<InputState>,
    /// Current case-insensitive filter query for the member management table.
    pub search_query: String,
    /// Selected non-owner role key for new invites.
    pub invite_role_key: String,
    /// Searchable role dropdown for new invites.
    pub invite_role_select: Entity<SelectState<SearchableVec<RoleOption>>>,
    /// Last synced key for `invite_role_select`.
    invite_role_sync_key: String,
    /// Redemption count input for new invites.
    pub invite_uses_input: Entity<InputState>,
    /// Expiration hours input for new invites.
    pub invite_hours_input: Entity<InputState>,
    _subs: Vec<Subscription>,
}

impl MembersInvitesState {
    /// Initializes member/invite form inputs and searchable role dropdown state.
    pub fn new(window: &mut Window, cx: &mut Context<ServerSettingsView>) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.members.search_placeholder").to_string())
        });
        let search_sub = cx.subscribe(&search_input, |this, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.members.search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        let invite_role_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let sub = cx.subscribe_in(
            &invite_role_select,
            window,
            |this, _, event: &SelectEvent<SearchableVec<RoleOption>>, _, cx| {
                if let SelectEvent::Confirm(Some(key)) = event {
                    this.members.invite_role_key = key.clone();
                    cx.notify();
                }
            },
        );
        Self {
            sub_tab: 0,
            search_input,
            search_query: String::new(),
            invite_role_key: "member".to_string(),
            invite_role_select,
            invite_role_sync_key: String::new(),
            invite_uses_input: cx.new(|cx| InputState::new(window, cx).default_value("1")),
            invite_hours_input: cx.new(|cx| InputState::new(window, cx).default_value("24")),
            _subs: vec![search_sub, sub],
        }
    }

    /// Updates localized input placeholders when the UI locale changes.
    pub fn sync_placeholders(&self, window: &mut Window, cx: &mut Context<ServerSettingsView>) {
        self.search_input.update(cx, |input, cx| {
            input.set_placeholder(t!("app.members.search_placeholder").to_string(), window, cx);
        });
    }

    // Rebuilds invite role dropdown options when server roles change.
    fn sync_invite_roles(
        &mut self,
        snap: &ServerSnapshot,
        window: &mut Window,
        cx: &mut Context<ServerSettingsView>,
    ) {
        let non_owner: Vec<&Role> = snap
            .sorted_roles()
            .into_iter()
            .filter(|r| r.key != "owner")
            .collect();
        let mut sync_key = String::new();
        for role in &non_owner {
            sync_key.push_str(&role.key);
            sync_key.push(':');
            sync_key.push_str(&role.display_name);
            sync_key.push('|');
        }
        if self.invite_role_sync_key == sync_key {
            return;
        }
        self.invite_role_sync_key = sync_key;
        if !non_owner.iter().any(|r| r.key == self.invite_role_key)
            && let Some(first) = non_owner.first()
        {
            self.invite_role_key = first.key.clone();
        }
        let selected = self.invite_role_key.clone();
        let options = build_role_options(non_owner);
        self.invite_role_select.update(cx, |state, cx| {
            state.set_items(options, window, cx);
            state.set_selected_value(&selected, window, cx);
        });
    }
}

impl ServerSettingsView {
    /// Renders the Members page (`user:read` member directory and `member.mute` active mutes list).
    pub(crate) fn render_members_tab(
        &mut self,
        snap: &ServerSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let can_read_users = snap.has_server_perm(Permission::UserRead);
        let can_mute = snap.has_perm_anywhere(Permission::MemberMute);

        if can_read_users && can_mute {
            let active = self.members.sub_tab.min(1);
            return v_flex()
                .w_full()
                .gap_4()
                .child(
                    TabBar::new("members-sub-tabs")
                        .underline()
                        .selected_index(active)
                        .on_click(cx.listener(|this, idx, _, cx| {
                            this.members.sub_tab = *idx;
                            cx.notify();
                        }))
                        .child(Tab::new().label(t!("app.server_settings.tab_members")))
                        .child(Tab::new().label(t!("app.server_settings.mutes.sub_muted"))),
                )
                .child(if active == 0 {
                    self.render_members_list(snap, cx).into_any_element()
                } else {
                    self.render_mutes_tab(snap, window, cx).into_any_element()
                })
                .into_any_element();
        }

        if can_read_users {
            return self.render_members_list(snap, cx).into_any_element();
        }

        self.render_mutes_tab(snap, window, cx).into_any_element()
    }

    // Renders the server member management table (`user:read` / `user:update` / `user:delete`).
    fn render_members_list(
        &self,
        snap: &ServerSnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.clone();
        store.update(cx, |s, cx| s.ensure_users(cx));
        let users_res = store.read(cx).users_resource().clone();
        if let Some(err) = users_res.error() {
            let retry_store = store.clone();
            return GroupBox::new()
                .id("members-list-box")
                .outline()
                .child(render_resource_error(
                    "members-load-error",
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
                .id("members-list-box")
                .outline()
                .child(render_list_skeleton(5, true, cx))
                .into_any_element();
        };
        let can_update = snap.has_server_perm(Permission::UserUpdate);
        let can_delete = snap.has_server_perm(Permission::UserDelete);
        let needle = self.members.search_query.trim().to_ascii_lowercase();
        let filtered_users: Vec<UserDetail> = users
            .into_iter()
            .filter(|u| {
                needle.is_empty()
                    || u.nickname.to_ascii_lowercase().contains(&needle)
                    || u.username.to_ascii_lowercase().contains(&needle)
            })
            .collect();
        let role_names: std::collections::HashMap<&str, &str> = snap
            .roles
            .iter()
            .map(|r| (r.key.as_str(), r.display_name.as_str()))
            .collect();

        v_flex()
            .w_full()
            .gap_3()
            .child(
                Input::new(&self.members.search_input)
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).xsmall()),
            )
            .child(
                GroupBox::new().id("members-list-box").outline().child(
                    v_flex()
                        .id("members-list-scroll")
                        .w_full()
                        .overflow_x_scrollbar()
                        .when(filtered_users.is_empty(), |col| {
                            col.child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("app.server_settings.members.empty_search")),
                            )
                        })
                        .children(filtered_users.into_iter().enumerate().map(|(idx, user)| {
                        let uid = user.id;
                        let current_nick = user.nickname.clone();
                        let is_self = uid == snap.self_state.id;
                        let is_owner = user.roles.iter().any(|r| r == "owner");
                        let is_local_account = user.auth_source == AuthSource::Local;
                        let destructive_protected = is_self || is_owner;
                        let row_busy = store.read(cx).is_pending(&PendingOp::MemberAction(uid));
                        let avatar_image = store.read(cx).avatar_source(user.avatar.as_deref());
                        let member_label = format!("{} (@{})", user.nickname, user.username);

                        h_flex()
                            .w_full()
                            .gap_4()
                            .items_center()
                            .justify_between()
                            .when(idx > 0, |row| {
                                row.mt_3()
                                    .pt_3()
                                    .border_t_1()
                                    .border_color(cx.theme().border)
                            })
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_3()
                                    .child(user_avatar(
                                        &user.nickname,
                                        avatar_image,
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
                                                    .child(user.nickname.clone()),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .line_height(ui_rem(16.))
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(format!("@{}", user.username)),
                                            ),
                                    ),
                            )
                            .child(
                                // Dedicated role/status column with fixed width so badges align
                                // vertically across every row regardless of action button counts.
                                h_flex()
                                    .w(ui_rem(196.))
                                    .flex_shrink_0()
                                    .items_center()
                                    .flex_wrap()
                                    .gap_1p5()
                                    .children(user.roles.iter().map(|role_key| {
                                        let label = role_names
                                            .get(role_key.as_str())
                                            .copied()
                                            .unwrap_or(role_key.as_str());
                                        secondary_tag(label.to_string())
                                    }))
                                    .when(!is_local_account, |r| {
                                        r.child(accent_tag(t!(
                                            "app.server_settings.members.auth_zephyrpass"
                                        )))
                                    })
                                    .when(user.banned, |r| {
                                        r.child(danger_tag(t!("app.common.banned")))
                                    }),
                            )
                            .child(
                                // Fixed-width right-aligned actions column keeps the middle role
                                // column pinned vertically while keeping actions flush to the
                                // right edge in both English and Chinese.
                                h_flex()
                                    .w(ui_rem(348.))
                                    .flex_shrink_0()
                                    .justify_end()
                                    .gap_2()
                                    .items_center()
                                    .when(row_busy, |row| {
                                        row.child(Spinner::new().xsmall().color(cx.theme().primary))
                                    })
                                    .when(can_update && is_local_account, |row| {
                                        let store = store.clone();
                                        let current_nick = current_nick.clone();
                                        row.child(
                                            hover_button(
                                                ("usr-rename", uid.raw() as u64),
                                                HoverButtonKind::Outline,
                                                move |btn| {
                                                    btn.small()
                                                        .label(t!(
                                                            "app.server_settings.members.edit_nickname"
                                                        ))
                                                        .on_click(move |_, window, cx| {
                                                            open_rename_member_dialog(
                                                                store.clone(),
                                                                uid,
                                                                current_nick.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        })
                                                },
                                            )
                                            .disabled(row_busy),
                                        )
                                    })
                                    .when(
                                        can_update && is_local_account && !destructive_protected,
                                        |row| {
                                        let store = store.clone();
                                        let member_label = member_label.clone();
                                        row.child(
                                            hover_button(
                                                ("usr-reset-pw", uid.raw() as u64),
                                                HoverButtonKind::Outline,
                                                move |btn| {
                                                    btn.small()
                                                        .label(t!(
                                                            "app.server_settings.members.reset_password"
                                                        ))
                                                        .on_click(move |_, window, cx| {
                                                            open_reset_password_dialog(
                                                                store.clone(),
                                                                uid,
                                                                member_label.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        })
                                                },
                                            )
                                            .disabled(row_busy),
                                        )
                                    })
                                    .when(can_update && !destructive_protected, |row| {
                                        let banned = user.banned;
                                        let member_label =
                                            format!("{} (@{})", user.nickname, user.username);
                                        let kind = if banned {
                                            HoverButtonKind::Outline
                                        } else {
                                            HoverButtonKind::DangerOutline
                                        };
                                        row.child(
                                            hover_button(
                                                ("usr-ban", uid.raw() as u64),
                                                kind,
                                                {
                                                    let store = store.clone();
                                                    move |btn| {
                                                        btn.small()
                                                            .w(ui_rem(74.))
                                                            .label(if banned {
                                                                t!("app.server_settings.members.unban")
                                                            } else {
                                                                t!("app.server_settings.members.ban")
                                                            })
                                                            .on_click(move |_, window, cx| {
                                                                if banned {
                                                                    with_store(&store, cx, |s, cx| {
                                                                        s.admin_set_banned(
                                                                            uid, false, false,
                                                                            window, cx,
                                                                        );
                                                                    });
                                                                } else {
                                                                    let store_confirm =
                                                                        store.clone();
                                                                    open_confirm_dialog(
                                                                        store.clone(),
                                                                        PendingOp::MemberAction(
                                                                            uid,
                                                                        ),
                                                                        "confirm-ban-member",
                                                                        t!(
                                                                            "app.confirm.ban_member_title"
                                                                        ),
                                                                        Some(
                                                                            member_label
                                                                                .clone()
                                                                                .into(),
                                                                        ),
                                                                        t!(
                                                                            "app.confirm.ban_member_desc"
                                                                        ),
                                                                        t!(
                                                                            "app.server_settings.members.ban"
                                                                        ),
                                                                        move |window, cx| {
                                                                            with_store(
                                                                                &store_confirm,
                                                                                cx,
                                                                                |s, cx| {
                                                                                    s.admin_set_banned(
                                                                                        uid,
                                                                                        true,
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
                                                            })
                                                    }
                                                },
                                            )
                                            .disabled(row_busy),
                                        )
                                    })
                                    .when(can_delete && !destructive_protected, |row| {
                                        let member_label =
                                            format!("{} (@{})", user.nickname, user.username);
                                        row.child(
                                            hover_button(
                                                ("usr-del", uid.raw() as u64),
                                                HoverButtonKind::DangerOutline,
                                                {
                                                    let store = store.clone();
                                                    move |btn| {
                                                        btn.small()
                                                            .icon(Icon::new(IconName::Trash))
                                                            .on_click(move |_, window, cx| {
                                                                let store_confirm = store.clone();
                                                                open_confirm_dialog(
                                                                    store.clone(),
                                                                    PendingOp::MemberAction(uid),
                                                                    "confirm-del-member",
                                                                    t!("app.confirm.delete_member_title"),
                                                                    Some(member_label.clone().into()),
                                                                    t!("app.confirm.delete_member_desc"),
                                                                    t!(
                                                                        "app.server_settings.members.delete_account"
                                                                    ),
                                                                    move |window, cx| {
                                                                        with_store(
                                                                            &store_confirm,
                                                                            cx,
                                                                            |s, cx| {
                                                                                s.admin_delete_user(
                                                                                    uid, true, window, cx,
                                                                                );
                                                                            },
                                                                        );
                                                                    },
                                                                    window,
                                                                    cx,
                                                                );
                                                            })
                                                    }
                                                },
                                            )
                                            .disabled(row_busy),
                                        )
                                    }),
                            )
                    })),
                ),
            )
            .into_any_element()
    }

    /// Renders the Registration Invites management tab (`invite.manage`).
    pub(crate) fn render_invites_tab(
        &mut self,
        profile: &ServerProfile,
        snap: &ServerSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.clone();
        self.members.sync_invite_roles(snap, window, cx);
        store.update(cx, |s, cx| s.ensure_invites(cx));
        let invites_res = store.read(cx).invites_resource().clone();
        let invites = invites_res.data().cloned();
        let invites_err = invites_res.error().cloned();
        let creating_invite = store.read(cx).is_pending(&PendingOp::CreateInvite);
        let reveal = store.read(cx).created_invite_reveal().cloned();

        v_flex()
            .w_full()
            .gap_4()
            .when_some(reveal, |this, created| {
                let join_url = profile
                    .card
                    .with_invite(created.code.clone())
                    .to_canonical_url();
                let code = created.code.clone();
                this.child(
                    v_flex()
                        .p_4()
                        .gap_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(cx.theme().warning)
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .child(t!("app.server_settings.invites.once_title")),
                                )
                                .child(hover_button("inv-reveal-close", HoverButtonKind::Ghost, {
                                    let store = store.clone();
                                    move |btn| {
                                        btn.small().icon(Icon::new(IconName::X)).on_click(
                                            move |_, _, cx| {
                                                with_store(&store, cx, |s, cx| {
                                                    s.clear_created_invite_reveal(cx);
                                                });
                                            },
                                        )
                                    }
                                })),
                        )
                        .child(
                            modal_body_text(t!("app.server_settings.invites.once_warning"), cx)
                                .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(modal_heading(code.clone()))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(hover_labeled_button(
                                            "inv-copy-code",
                                            HoverButtonKind::Outline,
                                            IconName::Copy,
                                            t!("app.server_settings.invites.copy_code"),
                                            Size::Medium,
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    AppStore::copy_text(code.clone(), window, cx);
                                                })
                                            },
                                        ))
                                        .child(hover_labeled_button(
                                            "inv-copy-url",
                                            HoverButtonKind::Primary,
                                            IconName::Copy,
                                            t!("app.server_settings.invites.copy_url"),
                                            Size::Medium,
                                            false,
                                            move |btn| {
                                                btn.on_click(move |_, window, cx| {
                                                    AppStore::copy_text(
                                                        join_url.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                })
                                            },
                                        )),
                                ),
                        ),
                )
            })
            .child(
                GroupBox::new().id("invites-create-box").outline().child(
                    v_flex()
                        .w_full()
                        .gap_3()
                        .child(setting_select_row(
                            t!("app.server_settings.invites.role"),
                            &self.members.invite_role_select,
                            creating_invite,
                            t!("app.common.search_role"),
                            false,
                            cx,
                        ))
                        .child(setting_divided_row(
                            t!("app.server_settings.invites.uses"),
                            Input::new(&self.members.invite_uses_input)
                                .w_64()
                                .disabled(creating_invite),
                            cx,
                        ))
                        .child(setting_divided_row(
                            t!("app.server_settings.invites.expires_in_hours"),
                            Input::new(&self.members.invite_hours_input)
                                .w_64()
                                .disabled(creating_invite),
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
                                    let on_create = cx.listener(|this, _, window, cx| {
                                        let uses_raw = this
                                            .members
                                            .invite_uses_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .to_string();
                                        let Ok(uses) = uses_raw.parse::<u32>() else {
                                            window.push_notification(
                                                Notification::error(t!("app.error.invalid_input")),
                                                cx,
                                            );
                                            return;
                                        };
                                        if uses == 0 {
                                            window.push_notification(
                                                Notification::error(t!("app.error.invalid_input")),
                                                cx,
                                            );
                                            return;
                                        }
                                        let hours_raw = this
                                            .members
                                            .invite_hours_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .to_string();
                                        let hours = if hours_raw.is_empty() {
                                            None
                                        } else {
                                            match hours_raw.parse::<u32>() {
                                                Ok(0) => None,
                                                Ok(h) => Some(h),
                                                Err(_) => {
                                                    window.push_notification(
                                                        Notification::error(t!(
                                                            "app.error.invalid_input"
                                                        )),
                                                        cx,
                                                    );
                                                    return;
                                                }
                                            }
                                        };
                                        let role_key = this.members.invite_role_key.clone();
                                        let store = this.store.clone();
                                        with_store(&store, cx, |s, cx| {
                                            s.create_invite(
                                                CreateInviteInput {
                                                    role_key,
                                                    uses,
                                                    expires_in_hours: hours,
                                                },
                                                window,
                                                cx,
                                            );
                                        });
                                    });
                                    hover_labeled_button(
                                        "inv-create-btn",
                                        HoverButtonKind::Primary,
                                        IconName::Plus,
                                        t!("app.server_settings.invites.create_invite"),
                                        Size::Medium,
                                        creating_invite,
                                        move |btn| btn.on_click(on_create),
                                    )
                                }),
                        ),
                ),
            )
            .child(
                GroupBox::new().id("invites-list-box").outline().child(
                    match (invites, invites_err) {
                        (None, Some(err)) => {
                            let retry_store = store.clone();
                            render_resource_error(
                                "invites-load-error",
                                &err,
                                move |_, cx| {
                                    with_store(&retry_store, cx, |s, cx| s.retry_invites(cx));
                                },
                                cx,
                            )
                            .into_any_element()
                        }
                        (None, None) => render_list_skeleton(3, false, cx).into_any_element(),
                        (Some(invites), _) => v_flex()
                            .w_full()
                            .when(invites.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!("app.server_settings.invites.empty")),
                                )
                            })
                            .children(invites.into_iter().enumerate().map(|(idx, inv)| {
                                let inv_id = inv.id;
                                let deleting =
                                    store.read(cx).is_pending(&PendingOp::DeleteInvite(inv_id));
                                let expiry_label = format_relative_expiry(
                                    inv.expires_at,
                                    t!("app.server_settings.invites.never_expires").into(),
                                );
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
                                        h_flex()
                                            .w(ui_rem(124.))
                                            .flex_shrink_0()
                                            .items_center()
                                            .child(accent_tag(inv.role_key.clone())),
                                    )
                                    .child(
                                        div()
                                            .w(ui_rem(140.))
                                            .flex_shrink_0()
                                            .text_sm()
                                            .font_features(tabular_numerals())
                                            .child(format!(
                                                "{}: {}",
                                                t!("app.server_settings.invites.uses_left"),
                                                inv.uses_left
                                            )),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .items_center()
                                            .gap_2()
                                            .child(secondary_tag(expiry_label))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_xs()
                                                    .font_features(tabular_numerals())
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(format!("#{}", inv.id)),
                                            ),
                                    )
                                    .child(hover_labeled_button(
                                        ("inv-del", inv_id.raw() as u64),
                                        HoverButtonKind::DangerOutline,
                                        IconName::Trash,
                                        t!("app.common.delete"),
                                        Size::Small,
                                        deleting,
                                        {
                                            let store = store.clone();
                                            move |btn| {
                                                btn.flex_shrink_0().on_click(
                                                    move |_, window, cx| {
                                                        with_store(&store, cx, |s, cx| {
                                                            s.delete_invite(inv_id, window, cx);
                                                        });
                                                    },
                                                )
                                            }
                                        },
                                    ))
                            }))
                            .into_any_element(),
                    },
                ),
            )
    }
}
