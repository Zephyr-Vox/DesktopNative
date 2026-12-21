//! Right-column inspector editors for channel groups, channels, and private ACL allowlists.

use crate::app::{AppStore, PendingOp, with_store};
use crate::ui::components::{
    BannerTone, HoverButtonKind, hover_button, hover_labeled_button, render_list_skeleton,
    render_resource_error, searchable_select, secondary_tag, setting_divided_row,
    setting_field_row, status_banner, visibility_toggle_group, warning_tag,
};
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::server_settings::channels::{AclTrigger, ManagedTarget};
use crate::ui::tokens::{SETTINGS_SELECT_MENU_MAX_HEIGHT, ui_rem};
use client_core::model::*;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Size, checkbox::Checkbox, h_flex, input::Input,
    switch::Switch, v_flex,
};
use gpui_kit::{
    Context, Entity, IntoElement, ParentElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use rust_i18n::t;

impl ServerSettingsView {
    // Renders the borderless general settings form for a selected group with Save pinned bottom-right.
    pub(super) fn render_group_editor(
        &self,
        group: &ChannelGroup,
        can_manage: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let gid = group.id;
        let etag = group.etag();
        let busy = self.store.read(cx).is_pending(&PendingOp::GroupMutate(gid));
        let disabled = busy || !can_manage;

        v_flex()
            .flex_1()
            .w_full()
            .justify_between()
            .gap_4()
            .child(
                v_flex()
                    .w_full()
                    .gap_3()
                    .child(setting_field_row(
                        t!("app.server_settings.channels.name"),
                        Input::new(&self.channels.name_input)
                            .w_64()
                            .disabled(disabled),
                    ))
                    .child(setting_divided_row(
                        t!("app.server_settings.channels.position"),
                        Input::new(&self.channels.position_input)
                            .w_64()
                            .disabled(disabled),
                        cx,
                    ))
                    .child(setting_divided_row(
                        t!("app.server_settings.channels.visibility"),
                        visibility_toggle_group(
                            "ch-visibility-group",
                            "vis-public",
                            "vis-private",
                            self.channels.visibility,
                            disabled,
                            cx.listener(|this, vis, _, cx| {
                                this.channels.visibility = *vis;
                                cx.notify();
                            }),
                        ),
                        cx,
                    )),
            )
            .when(can_manage, |col| {
                col.child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .items_center()
                        .pt_3()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child({
                            let on_save = cx.listener(move |this, _, window, cx| {
                                let name = this.channels.name_input.read(cx).value().to_string();
                                let position = this
                                    .channels
                                    .position_input
                                    .read(cx)
                                    .value()
                                    .parse::<i32>()
                                    .unwrap_or(0);
                                let visibility = this.channels.visibility;
                                let store = this.store.clone();
                                let etag = etag.clone();
                                with_store(&store, cx, |s, cx| {
                                    s.update_group(
                                        UpdateGroupInput {
                                            group_id: gid,
                                            if_match: etag,
                                            name,
                                            position,
                                            visibility,
                                        },
                                        window,
                                        cx,
                                    );
                                });
                            });
                            hover_button("grp-save-btn", HoverButtonKind::Primary, move |btn| {
                                btn.label(t!("app.common.save")).on_click(on_save)
                            })
                            .loading(busy)
                        }),
                )
            })
    }

    // Renders the borderless general settings form for a selected channel with Save pinned bottom-right.
    pub(super) fn render_channel_editor(
        &self,
        channel: &Channel,
        can_manage: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cid = channel.id;
        let etag = channel.etag();
        let busy = self
            .store
            .read(cx)
            .is_pending(&PendingOp::ChannelMutate(cid));
        let disabled = busy || !can_manage;
        let moving_group = self.channels.parent_group != channel.group_id;
        let mode_label = match channel.mode {
            ChannelMode::Voice => t!("app.channel.mode_voice"),
            ChannelMode::Text => t!("app.channel.mode_text"),
            ChannelMode::Announcement => t!("app.channel.mode_announcement"),
        };

        v_flex()
            .flex_1()
            .w_full()
            .justify_between()
            .gap_4()
            .child(
                v_flex()
                    .w_full()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(secondary_tag(mode_label))
                            .when(channel.temporary, |row| {
                                row.child(warning_tag(t!("app.common.temporary")))
                            }),
                    )
                    .child(setting_field_row(
                        t!("app.server_settings.channels.name"),
                        Input::new(&self.channels.name_input)
                            .w_64()
                            .disabled(disabled),
                    ))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .pt_3()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(setting_field_row(
                                t!("app.server_settings.channels.parent_group"),
                                div().w_64().flex_shrink_0().child(searchable_select(
                                    &self.channels.parent_group_select,
                                    SETTINGS_SELECT_MENU_MAX_HEIGHT,
                                    disabled,
                                    t!("app.common.search_group"),
                                    cx,
                                )),
                            ))
                            .when(moving_group, |box_el| {
                                box_el.child(status_banner(
                                    "move-group-warn",
                                    BannerTone::Warning,
                                    t!("app.server_settings.channels.move_group_warning"),
                                    cx,
                                ))
                            }),
                    )
                    .child(setting_divided_row(
                        t!("app.server_settings.channels.visibility"),
                        visibility_toggle_group(
                            "ch-visibility-group",
                            "vis-public",
                            "vis-private",
                            self.channels.visibility,
                            disabled,
                            cx.listener(|this, vis, _, cx| {
                                this.channels.visibility = *vis;
                                cx.notify();
                            }),
                        ),
                        cx,
                    ))
                    .when(channel.mode == ChannelMode::Voice, |col| {
                        col.child(setting_divided_row(
                            t!("app.server_settings.channels.capacity"),
                            Input::new(&self.channels.capacity_input)
                                .w_64()
                                .disabled(disabled),
                            cx,
                        ))
                    })
                    .child(setting_divided_row(
                        t!("app.server_settings.channels.position"),
                        Input::new(&self.channels.position_input)
                            .w_64()
                            .disabled(disabled),
                        cx,
                    ))
                    .child(setting_divided_row(
                        t!("app.common.pinned"),
                        Switch::new("ch-pinned-switch")
                            .checked(self.channels.pinned)
                            .disabled(disabled)
                            .on_change(cx.listener(|this, val, _, cx| {
                                this.channels.pinned = *val;
                                cx.notify();
                            })),
                        cx,
                    )),
            )
            .when(can_manage, |col| {
                col.child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .items_center()
                        .pt_3()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child({
                            let on_save = cx.listener(move |this, _, window, cx| {
                                let name = this.channels.name_input.read(cx).value().to_string();
                                let position = this
                                    .channels
                                    .position_input
                                    .read(cx)
                                    .value()
                                    .parse::<i32>()
                                    .unwrap_or(0);
                                let capacity = this
                                    .channels
                                    .capacity_input
                                    .read(cx)
                                    .value()
                                    .parse::<u16>()
                                    .unwrap_or(256);
                                let group_id = this.channels.parent_group;
                                let visibility = this.channels.visibility;
                                let pinned = this.channels.pinned;
                                let store = this.store.clone();
                                let etag = etag.clone();
                                with_store(&store, cx, |s, cx| {
                                    s.update_channel(
                                        UpdateChannelInput {
                                            channel_id: cid,
                                            if_match: etag,
                                            group_id,
                                            name,
                                            visibility,
                                            capacity,
                                            position,
                                            pinned,
                                        },
                                        window,
                                        cx,
                                    );
                                });
                            });
                            hover_button("ch-save-btn", HoverButtonKind::Primary, move |btn| {
                                btn.label(t!("app.common.save")).on_click(on_save)
                            })
                            .loading(busy)
                        }),
                )
            })
    }

    // Renders the Private ACL allowlist manager for a group or channel.
    pub(super) fn render_acl_editor(
        &self,
        snap: &ServerSnapshot,
        target: ManagedTarget,
        store: &Entity<AppStore>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        store.update(cx, |s, cx| match target {
            ManagedTarget::Group(gid) => s.ensure_group_access(gid, cx),
            ManagedTarget::Channel(cid) => s.ensure_channel_access(cid, cx),
        });
        let (entries, acl_err, etag, has_private_parent, acl_busy) = match target {
            ManagedTarget::Group(gid) => {
                let etag = snap.group_by_id(gid).map(|g| g.etag()).unwrap_or_default();
                let res = store.read(cx).group_access_resource(gid).cloned();
                let entries = res.as_ref().and_then(|r| r.data().cloned());
                let err = res.as_ref().and_then(|r| r.error().cloned());
                let busy = store.read(cx).is_pending(&PendingOp::GroupAclMutate(gid));
                (entries, err, etag, false, busy)
            }
            ManagedTarget::Channel(cid) => {
                let ch = snap.channel_by_id(cid);
                let etag = ch.map(|c| c.etag()).unwrap_or_default();
                let priv_parent = ch
                    .and_then(|c| c.group_id)
                    .and_then(|gid| snap.group_by_id(gid))
                    .is_some_and(|g| g.visibility == Visibility::Private);
                let res = store.read(cx).channel_access_resource(cid).cloned();
                let entries = res.as_ref().and_then(|r| r.data().cloned());
                let err = res.as_ref().and_then(|r| r.error().cloned());
                let busy = store.read(cx).is_pending(&PendingOp::ChannelAclMutate(cid));
                (entries, err, etag, priv_parent, busy)
            }
        };
        let grant_parent = self.channels.grant_parent;
        let active_trigger = acl_busy.then_some(self.channels.last_acl_trigger).flatten();
        let users_by_id = snap.user_index();

        v_flex()
            .flex_1()
            .w_full()
            .gap_4()
            .child(
                v_flex()
                    .w_full()
                    .gap_3()
                    .when(has_private_parent, |this| {
                        this.child(
                            Checkbox::new("acl-grant-parent")
                                .checked(grant_parent)
                                .disabled(acl_busy)
                                .label(
                                    t!("app.server_settings.channels.acl_grant_parent").to_string(),
                                )
                                .on_change(cx.listener(|this, checked, _, cx| {
                                    this.channels.grant_parent = *checked;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(setting_field_row(
                        t!("app.server_settings.channels.acl_add_role"),
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(div().w_56().flex_shrink_0().child(searchable_select(
                                &self.channels.acl_role_select,
                                SETTINGS_SELECT_MENU_MAX_HEIGHT,
                                acl_busy,
                                t!("app.common.search_role"),
                                cx,
                            )))
                            .child({
                                let grant_role_loading =
                                    active_trigger == Some(AclTrigger::GrantRole);
                                let grant_role_disabled =
                                    self.channels.acl_role_key.is_none() || acl_busy;
                                let on_grant_role = cx.listener({
                                    let etag = etag.clone();
                                    let role_key = self.channels.acl_role_key.clone();
                                    move |this, _, window, cx| {
                                        let Some(role_key) = role_key.clone() else {
                                            return;
                                        };
                                        this.channels.last_acl_trigger =
                                            Some(AclTrigger::GrantRole);
                                        let principal = AccessPrincipal::Role(role_key);
                                        let store = this.store.clone();
                                        with_store(&store, cx, |s, cx| match target {
                                            ManagedTarget::Group(gid) => {
                                                s.add_group_access(
                                                    gid, &etag, principal, window, cx,
                                                );
                                            }
                                            ManagedTarget::Channel(cid) => {
                                                s.add_channel_access(
                                                    cid,
                                                    &etag,
                                                    principal,
                                                    grant_parent,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        });
                                    }
                                });
                                hover_labeled_button(
                                    "acl-grant-role-btn",
                                    HoverButtonKind::Outline,
                                    IconName::Plus,
                                    t!("app.common.add"),
                                    Size::Medium,
                                    grant_role_loading,
                                    move |btn| btn.on_click(on_grant_role),
                                )
                                .disabled(grant_role_disabled)
                            }),
                    ))
                    .child(setting_field_row(
                        t!("app.server_settings.channels.acl_add_user"),
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(div().w_56().flex_shrink_0().child(searchable_select(
                                &self.channels.acl_member_select,
                                SETTINGS_SELECT_MENU_MAX_HEIGHT,
                                acl_busy,
                                t!("app.common.search_member"),
                                cx,
                            )))
                            .child({
                                let grant_user_loading =
                                    active_trigger == Some(AclTrigger::GrantUser);
                                let grant_user_disabled =
                                    self.channels.acl_member_id.is_none() || acl_busy;
                                let on_grant_user = cx.listener({
                                    let etag = etag.clone();
                                    let uid = self.channels.acl_member_id;
                                    move |this, _, window, cx| {
                                        let Some(uid) = uid else {
                                            return;
                                        };
                                        this.channels.last_acl_trigger =
                                            Some(AclTrigger::GrantUser);
                                        let principal = AccessPrincipal::User(uid);
                                        let store = this.store.clone();
                                        with_store(&store, cx, |s, cx| match target {
                                            ManagedTarget::Group(gid) => {
                                                s.add_group_access(
                                                    gid, &etag, principal, window, cx,
                                                );
                                            }
                                            ManagedTarget::Channel(cid) => {
                                                s.add_channel_access(
                                                    cid,
                                                    &etag,
                                                    principal,
                                                    grant_parent,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        });
                                    }
                                });
                                hover_labeled_button(
                                    "acl-grant-user-btn",
                                    HoverButtonKind::Outline,
                                    IconName::Plus,
                                    t!("app.common.add"),
                                    Size::Medium,
                                    grant_user_loading,
                                    move |btn| btn.on_click(on_grant_user),
                                )
                                .disabled(grant_user_disabled)
                            }),
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .pt_4()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(match (entries, acl_err) {
                        (None, Some(err)) => {
                            let retry_store = store.clone();
                            render_resource_error(
                                "acl-load-error",
                                &err,
                                move |_, cx| {
                                    with_store(&retry_store, cx, |s, cx| match target {
                                        ManagedTarget::Group(gid) => s.retry_group_access(gid, cx),
                                        ManagedTarget::Channel(cid) => {
                                            s.retry_channel_access(cid, cx)
                                        }
                                    });
                                },
                                cx,
                            )
                            .into_any_element()
                        }
                        (None, None) => render_list_skeleton(3, false, cx).into_any_element(),
                        (Some(entries), _) => v_flex()
                            .w_full()
                            .when(entries.is_empty(), |box_el| {
                                box_el.child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!("app.server_settings.channels.acl_empty")),
                                )
                            })
                            .children(entries.into_iter().enumerate().map(|(idx, entry)| {
                                let access_id = entry.id;
                                let label = match &entry.principal {
                                    AccessPrincipal::Role(key) => {
                                        let role_name = snap
                                            .roles
                                            .iter()
                                            .find(|r| r.key == *key)
                                            .map(|r| r.display_name.as_str())
                                            .unwrap_or(key.as_str());
                                        format!(
                                            "{}: {role_name}",
                                            t!("app.server_settings.channels.acl_role_prefix")
                                        )
                                    }
                                    AccessPrincipal::User(uid) => users_by_id
                                        .get(uid)
                                        .map(|u| u.nickname.clone())
                                        .unwrap_or_else(|| uid.to_string()),
                                };
                                let etag = etag.clone();
                                let removing_this =
                                    active_trigger == Some(AclTrigger::Remove(access_id));

                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .gap_3()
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
                                            .child(label),
                                    )
                                    .child({
                                        let on_remove = cx.listener(move |this, _, window, cx| {
                                            this.channels.last_acl_trigger =
                                                Some(AclTrigger::Remove(access_id));
                                            let store = this.store.clone();
                                            with_store(&store, cx, |s, cx| match target {
                                                ManagedTarget::Group(gid) => {
                                                    s.delete_group_access(
                                                        gid, access_id, &etag, window, cx,
                                                    );
                                                }
                                                ManagedTarget::Channel(cid) => {
                                                    s.delete_channel_access(
                                                        cid, access_id, &etag, window, cx,
                                                    );
                                                }
                                            });
                                        });
                                        hover_labeled_button(
                                            ("acl-del", access_id.raw() as u64),
                                            HoverButtonKind::DangerOutline,
                                            IconName::Trash,
                                            t!("app.common.remove"),
                                            Size::Small,
                                            removing_this,
                                            move |btn| btn.flex_shrink_0().on_click(on_remove),
                                        )
                                        .disabled(acl_busy && !removing_this)
                                    })
                            }))
                            .into_any_element(),
                    }),
            )
    }
}
