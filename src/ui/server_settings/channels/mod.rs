//! Three-column Groups, Channels, and ACL management workspace inside Server Settings:
//! Column 1 lists channel groups (+ Ungrouped), Column 2 lists channels inside the selected
//! group, and Column 3 edits the selected group or channel's general properties and ACLs.

mod dialogs;
mod editor;

use crate::app::{PendingOp, with_store};
use crate::ui::components::{
    HoverButtonKind, IconLabel, hover_button, hover_labeled_button, hover_surface, lerp_oklab,
};
use crate::ui::dialogs::open_confirm_dialog;
use crate::ui::select_items::{
    MemberOption, ParentGroupOption, RoleOption, build_member_options_from_summaries,
    build_parent_group_options, build_role_options,
};
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::tokens::{
    HEADER_HEIGHT, group_label, interactive_hover_bg, interactive_selected_bg, ui_rem,
};
use client_core::model::*;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, TITLE_BAR_HEIGHT, h_flex,
    input::InputState,
    scroll::ScrollableElement as _,
    select::{SearchableVec, SelectEvent, SelectState},
    tab::{Tab, TabBar},
    v_flex, window_paddings,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use rust_i18n::t;

/// Selected group or channel entity currently open in the right-hand inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedTarget {
    /// Editing a channel group.
    Group(SnowflakeId),
    /// Editing a channel.
    Channel(SnowflakeId),
}

/// Identifies which ACL button triggered the currently in-flight ACL mutation so only the
/// clicked control spins while all ACL buttons stay disabled for `If-Match` mutual exclusion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AclTrigger {
    GrantRole,
    GrantUser,
    Remove(SnowflakeId),
}

/// Persistent form states owned by [`ServerSettingsView`] for the three-column Channels tab.
pub struct ChannelsTabState {
    /// Selected group bucket in Column 1 (`Some(gid)` for a group, `None` for Ungrouped).
    pub selected_group: Option<SnowflakeId>,
    /// Tracks whether `selected_group` has been initialized from the first snapshot.
    group_initialized: bool,
    /// Currently selected group or channel open in Column 3.
    pub target: Option<ManagedTarget>,
    /// Active inspector sub-tab (`0 = General`, `1 = Access Control`).
    pub sub_tab: usize,
    /// Shared name input for selected group or channel.
    pub name_input: Entity<InputState>,
    /// Shared sort-order input for selected group or channel.
    pub position_input: Entity<InputState>,
    /// Capacity input (`1..=256`) for voice channels.
    pub capacity_input: Entity<InputState>,
    /// Selected visibility for the active target.
    pub visibility: Visibility,
    /// Selected parent group for the active channel.
    pub parent_group: Option<SnowflakeId>,
    /// Searchable parent group dropdown for channels.
    pub parent_group_select: Entity<SelectState<SearchableVec<ParentGroupOption>>>,
    parent_group_sync_key: String,
    /// Selected role key in the ACL Grant Role dropdown.
    pub acl_role_key: Option<String>,
    /// Searchable role dropdown for ACL grants.
    pub acl_role_select: Entity<SelectState<SearchableVec<RoleOption>>>,
    acl_role_sync_key: String,
    /// Selected user ID in the ACL Grant Member dropdown.
    pub acl_member_id: Option<SnowflakeId>,
    /// Searchable member dropdown for ACL grants.
    pub acl_member_select: Entity<SelectState<SearchableVec<MemberOption>>>,
    acl_member_sync_key: String,
    /// Selected pinned state for the active channel.
    pub pinned: bool,
    /// Whether `grant_parent` is checked when adding a channel ACL entry.
    pub grant_parent: bool,
    /// Most recent ACL action button clicked for precise loading spinner targeting.
    pub(super) last_acl_trigger: Option<AclTrigger>,
    /// Tracks which `(target, version)` was last hydrated into the text inputs.
    pub hydrated_key: String,
    _subs: Vec<Subscription>,
}

impl ChannelsTabState {
    /// Initializes empty form input states and searchable dropdown subscriptions.
    pub fn new(window: &mut Window, cx: &mut Context<ServerSettingsView>) -> Self {
        let parent_group_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let acl_role_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let acl_member_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });

        let subs = vec![
            cx.subscribe_in(
                &parent_group_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<ParentGroupOption>>, _, cx| {
                    if let SelectEvent::Confirm(Some(group_id)) = event {
                        this.channels.parent_group = *group_id;
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &acl_role_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<RoleOption>>, _, cx| {
                    if let SelectEvent::Confirm(Some(key)) = event {
                        this.channels.acl_role_key = Some(key.clone());
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &acl_member_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<MemberOption>>, _, cx| {
                    if let SelectEvent::Confirm(Some(uid)) = event {
                        this.channels.acl_member_id = Some(*uid);
                        cx.notify();
                    }
                },
            ),
        ];

        Self {
            selected_group: None,
            group_initialized: false,
            target: None,
            sub_tab: 0,
            name_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t!("app.server_settings.channels.name_placeholder").to_string())
            }),
            position_input: cx.new(|cx| InputState::new(window, cx).default_value("0")),
            capacity_input: cx.new(|cx| InputState::new(window, cx).default_value("256")),
            visibility: Visibility::Public,
            parent_group: None,
            parent_group_select,
            parent_group_sync_key: String::new(),
            acl_role_key: None,
            acl_role_select,
            acl_role_sync_key: String::new(),
            acl_member_id: None,
            acl_member_select,
            acl_member_sync_key: String::new(),
            pinned: false,
            grant_parent: false,
            last_acl_trigger: None,
            hydrated_key: String::new(),
            _subs: subs,
        }
    }

    /// Updates localized input placeholders after a locale switch.
    pub fn sync_placeholders(&self, window: &mut Window, cx: &mut Context<ServerSettingsView>) {
        self.name_input.update(cx, |input, cx| {
            input.set_placeholder(
                t!("app.server_settings.channels.name_placeholder").to_string(),
                window,
                cx,
            );
        });
    }

    /// Hydrates editor inputs, group selection, and searchable dropdowns from the latest snapshot.
    pub fn sync_from_snapshot(
        &mut self,
        snap: &ServerSnapshot,
        locale_tag: &str,
        window: &mut Window,
        cx: &mut Context<ServerSettingsView>,
    ) {
        let mut group_sig = format!("{locale_tag}:");
        for g in snap.sorted_groups() {
            group_sig.push_str(&g.id.to_string());
            group_sig.push(':');
            group_sig.push_str(&g.name);
            group_sig.push('|');
        }
        if self.parent_group_sync_key != group_sig {
            self.parent_group_sync_key = group_sig;
            let options = build_parent_group_options(snap);
            let selected = self.parent_group;
            self.parent_group_select.update(cx, |state, cx| {
                state.set_items(options, window, cx);
                state.set_selected_value(&selected, window, cx);
            });
        }

        let non_owner_roles: Vec<&Role> = snap
            .sorted_roles()
            .into_iter()
            .filter(|r| r.key != "owner")
            .collect();
        let mut role_sig = String::new();
        for role in &non_owner_roles {
            role_sig.push_str(&role.key);
            role_sig.push(':');
            role_sig.push_str(&role.display_name);
            role_sig.push('|');
        }
        if self.acl_role_sync_key != role_sig {
            self.acl_role_sync_key = role_sig;
            if !non_owner_roles
                .iter()
                .any(|r| Some(r.key.as_str()) == self.acl_role_key.as_deref())
            {
                self.acl_role_key = non_owner_roles.first().map(|r| r.key.clone());
            }
            let selected = self.acl_role_key.clone();
            let options = build_role_options(non_owner_roles);
            self.acl_role_select.update(cx, |state, cx| {
                state.set_items(options, window, cx);
                if let Some(ref key) = selected {
                    state.set_selected_value(key, window, cx);
                }
            });
        }

        let mut member_sig = String::new();
        for u in &snap.users {
            member_sig.push_str(&u.id.to_string());
            member_sig.push(':');
            member_sig.push_str(&u.nickname);
            member_sig.push('|');
        }
        if self.acl_member_sync_key != member_sig {
            self.acl_member_sync_key = member_sig;
            if !snap.users.iter().any(|u| Some(u.id) == self.acl_member_id) {
                self.acl_member_id = snap.users.first().map(|u| u.id);
            }
            let selected = self.acl_member_id;
            let options = build_member_options_from_summaries(&snap.users, None);
            self.acl_member_select.update(cx, |state, cx| {
                state.set_items(options, window, cx);
                if let Some(uid) = selected {
                    state.set_selected_value(&uid, window, cx);
                }
            });
        }

        // Reconcile selected group bucket if uninitialized or deleted.
        if !self.group_initialized {
            self.group_initialized = true;
            self.selected_group = snap.sorted_groups().first().map(|g| g.id);
        } else if let Some(gid) = self.selected_group
            && snap.group_by_id(gid).is_none()
        {
            self.selected_group = snap.sorted_groups().first().map(|g| g.id);
        }

        // Reconcile edited target if deleted or unset.
        match self.target {
            Some(ManagedTarget::Group(gid)) if snap.group_by_id(gid).is_none() => {
                self.target = None;
            }
            Some(ManagedTarget::Channel(cid)) if snap.channel_by_id(cid).is_none() => {
                self.target = None;
            }
            _ => {}
        }
        if self.target.is_none() {
            self.target = self.selected_group.map(ManagedTarget::Group).or_else(|| {
                snap.sorted_ungrouped_channels()
                    .first()
                    .map(|c| ManagedTarget::Channel(c.id))
            });
        }

        match self.target {
            Some(ManagedTarget::Group(gid)) => {
                if let Some(group) = snap.group_by_id(gid) {
                    let key = format!("g:{}:{}", group.id, group.version);
                    if self.hydrated_key != key {
                        self.hydrated_key = key;
                        let name = group.name.clone();
                        let pos = group.position.to_string();
                        self.visibility = group.visibility;
                        self.name_input
                            .update(cx, |i, cx| i.set_value(name, window, cx));
                        self.position_input
                            .update(cx, |i, cx| i.set_value(pos, window, cx));
                    }
                }
            }
            Some(ManagedTarget::Channel(cid)) => {
                if let Some(ch) = snap.channel_by_id(cid) {
                    let key = format!("c:{}:{}", ch.id, ch.version);
                    if self.hydrated_key != key {
                        self.hydrated_key = key;
                        let name = ch.name.clone();
                        let pos = ch.position.to_string();
                        let cap = ch.capacity.to_string();
                        self.visibility = ch.visibility;
                        self.parent_group = ch.group_id;
                        self.pinned = ch.pinned;
                        let parent_selected = self.parent_group;
                        self.parent_group_select.update(cx, |state, cx| {
                            state.set_selected_value(&parent_selected, window, cx);
                        });
                        self.name_input
                            .update(cx, |i, cx| i.set_value(name, window, cx));
                        self.position_input
                            .update(cx, |i, cx| i.set_value(pos, window, cx));
                        self.capacity_input
                            .update(cx, |i, cx| i.set_value(cap, window, cx));
                    }
                }
            }
            None => {}
        }
    }
}

impl ServerSettingsView {
    /// Renders the three-column Groups, Channels, and Inspector management workspace.
    pub(crate) fn render_channels_tab(
        &mut self,
        snap: &ServerSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale_tag = self.store.read(cx).locale().code();
        self.channels
            .sync_from_snapshot(snap, locale_tag, window, cx);
        let store = self.store.clone();
        let can_create_group = snap.has_server_perm(Permission::GroupCreate);
        let selected_group = self.channels.selected_group;
        let can_create_ch = selected_group.map_or_else(
            || snap.has_server_perm(Permission::ChannelCreate),
            |gid| snap.has_group_perm(gid, Permission::ChannelCreate),
        );
        let can_create_temp = selected_group.map_or_else(
            || snap.has_server_perm(Permission::ChannelCreateTemporary),
            |gid| snap.has_group_perm(gid, Permission::ChannelCreateTemporary),
        );
        let target = self.channels.target;

        let groups = snap.sorted_groups();
        let channels_in_bucket: Vec<&Channel> = match selected_group {
            Some(gid) => snap.sorted_channels_in_group(gid),
            None => snap.sorted_ungrouped_channels(),
        };

        // Compute exact inner viewport height so the 3-column dividers reach the bottom edge
        // cleanly without overflowing `SettingPage`'s virtual list and triggering a scrollbar.
        let rem = window.rem_size();
        let wp = window_paddings(window);
        let conflict_h = if self.store.read(cx).precondition_conflict() {
            ui_rem(40.).to_pixels(rem)
        } else {
            px(0.)
        };
        let plaintext_h = if self
            .store
            .read(cx)
            .active_server()
            .is_some_and(|p| !p.card.tls)
        {
            ui_rem(28.).to_pixels(rem)
        } else {
            px(0.)
        };
        let chrome_h = wp.top
            + wp.bottom
            + TITLE_BAR_HEIGHT
            + HEADER_HEIGHT.to_pixels(rem)
            + ui_rem(100.).to_pixels(rem)
            + conflict_h
            + plaintext_h;
        let workspace_min_h = (window.viewport_size().height - chrome_h).max(px(280.));

        h_flex()
            .id("channels-workspace-scroll")
            .w_full()
            .min_h(workspace_min_h)
            .overflow_x_scrollbar()
            .items_stretch()
            // Column 1: Groups list + Ungrouped bucket + bottom-pinned "+ New Group" button.
            .child(
                v_flex()
                    .w(ui_rem(196.))
                    .flex_shrink_0()
                    .pr_3()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .child(h_flex().px_2().pb_2().child(group_label(
                        t!("app.server_settings.channels.groups_column"),
                        cx,
                    )))
                    .child(
                        v_flex()
                            .flex_1()
                            .w_full()
                            .gap_0p5()
                            .children(groups.into_iter().map(|group| {
                                let gid = group.id;
                                let etag = group.etag();
                                let bucket_active = selected_group == Some(gid);
                                let editing_group = target == Some(ManagedTarget::Group(gid));
                                let has_children = snap.has_channels_in_group(gid);
                                let can_manage_group =
                                    snap.has_group_perm(gid, Permission::GroupManage);
                                let group_busy =
                                    store.read(cx).is_pending(&PendingOp::GroupMutate(gid));
                                let icon = if group.visibility == Visibility::Private {
                                    IconName::Lock
                                } else {
                                    IconName::Folder
                                };

                                list_item_row(
                                    ("mgmt-grp-col", gid.raw() as u64),
                                    icon,
                                    group.name.clone(),
                                    bucket_active,
                                    editing_group,
                                    None,
                                    can_manage_group.then(|| {
                                        hover_button(
                                            ("mgmt-grp-del", gid.raw() as u64),
                                            HoverButtonKind::Danger,
                                            {
                                                let store = store.clone();
                                                let group_name = group.name.clone();
                                                move |btn| {
                                                    btn.xsmall()
                                                        .flex_shrink_0()
                                                        .when(has_children, |btn| {
                                                            btn.tooltip(t!(
                                                                "app.server_settings.channels.group_not_empty"
                                                            ))
                                                        })
                                                        .icon(Icon::new(IconName::Trash))
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| {
                                                                cx.stop_propagation();
                                                            },
                                                        )
                                                        .on_click(move |_, window, cx| {
                                                            let store_confirm = store.clone();
                                                            let etag = etag.clone();
                                                            open_confirm_dialog(
                                                                store.clone(),
                                                                PendingOp::GroupMutate(gid),
                                                                "confirm-del-group",
                                                                t!("app.confirm.delete_group_title"),
                                                                Some(group_name.clone().into()),
                                                                t!("app.confirm.delete_group_desc"),
                                                                t!("app.common.delete"),
                                                                move |window, cx| {
                                                                    with_store(
                                                                        &store_confirm,
                                                                        cx,
                                                                        |s, cx| {
                                                                            s.delete_group(
                                                                                gid, &etag, true,
                                                                                window, cx,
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
                                        .loading(group_busy)
                                        .disabled(has_children)
                                        .into_any_element()
                                    }),
                                    cx.listener(move |this, _, _, cx| {
                                        this.channels.selected_group = Some(gid);
                                        this.channels.target = Some(ManagedTarget::Group(gid));
                                        this.channels.hydrated_key.clear();
                                        cx.notify();
                                    }),
                                )
                            }))
                            .child(
                                div()
                                    .mt_1()
                                    .pt_1()
                                    .border_t_1()
                                    .border_color(cx.theme().border)
                                    .child(
                                        list_item_row(
                                            ("mgmt-grp-ungrouped", 0_u64),
                                            IconName::Folder,
                                            t!("app.common.ungrouped").to_string(),
                                            selected_group.is_none(),
                                            false,
                                            None,
                                            None,
                                            cx.listener(|this, _, _, cx| {
                                                this.channels.selected_group = None;
                                                let first_ungrouped =
                                                    this.store.read(cx).snapshot().and_then(|s| {
                                                        s.sorted_ungrouped_channels()
                                                            .first()
                                                            .map(|c| ManagedTarget::Channel(c.id))
                                                    });
                                                this.channels.target = first_ungrouped;
                                                this.channels.hydrated_key.clear();
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .when(can_create_group, |col| {
                        col.child(
                            div()
                                .mt_3()
                                .pt_3()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child({
                                    let on_new_group = cx.listener(|this, _, window, cx| {
                                        this.open_create_group_dialog(window, cx);
                                    });
                                    hover_labeled_button(
                                        "mgmt-new-group",
                                        HoverButtonKind::Ghost,
                                        IconName::Plus,
                                        t!("app.server_settings.channels.new_group"),
                                        Size::Medium,
                                        false,
                                        move |btn| btn.w_full().on_click(on_new_group),
                                    )
                                }),
                        )
                    }),
            )
            // Column 2: Channels inside the selected group + bottom-pinned "+ New Channel" button.
            .child(
                v_flex()
                    .w(ui_rem(216.))
                    .flex_shrink_0()
                    .px_3()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .child(h_flex().px_2().pb_2().child(group_label(
                        t!("app.server_settings.channels.channels_column"),
                        cx,
                    )))
                    .child(
                        v_flex()
                            .flex_1()
                            .w_full()
                            .gap_0p5()
                            .when(channels_in_bucket.is_empty(), |col| {
                                col.child(
                                    div()
                                        .px_2()
                                        .py_3()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!("app.server_settings.channels.empty_channels")),
                                )
                            })
                            .children(channels_in_bucket.into_iter().map(|ch| {
                                let cid = ch.id;
                                let etag = ch.etag();
                                let selected = target == Some(ManagedTarget::Channel(cid));
                                let can_manage_ch =
                                    snap.has_channel_perm(cid, Permission::ChannelManage);
                                let ch_busy =
                                    store.read(cx).is_pending(&PendingOp::ChannelMutate(cid));
                                let icon = match ch.mode {
                                    ChannelMode::Voice => IconName::Volume2,
                                    ChannelMode::Text => IconName::Hash,
                                    ChannelMode::Announcement => IconName::Megaphone,
                                };
                                let badge = ch.temporary.then(|| {
                                    Icon::new(IconName::Hourglass)
                                        .xsmall()
                                        .flex_shrink_0()
                                        .text_color(cx.theme().warning)
                                        .into_any_element()
                                });

                                list_item_row(
                                    ("mgmt-ch-col", cid.raw() as u64),
                                    icon,
                                    ch.name.clone(),
                                    selected,
                                    selected,
                                    badge,
                                    can_manage_ch.then(|| {
                                        hover_button(
                                            ("mgmt-ch-del", cid.raw() as u64),
                                            HoverButtonKind::Danger,
                                            {
                                                let store = store.clone();
                                                let ch_name = ch.name.clone();
                                                move |btn| {
                                                    btn.xsmall()
                                                        .flex_shrink_0()
                                                        .icon(Icon::new(IconName::Trash))
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| {
                                                                cx.stop_propagation();
                                                            },
                                                        )
                                                        .on_click(move |_, window, cx| {
                                                            let store_confirm = store.clone();
                                                            let etag = etag.clone();
                                                            open_confirm_dialog(
                                                                store.clone(),
                                                                PendingOp::ChannelMutate(cid),
                                                                "confirm-del-channel",
                                                                t!(
                                                                    "app.confirm.delete_channel_title"
                                                                ),
                                                                Some(ch_name.clone().into()),
                                                                t!(
                                                                    "app.confirm.delete_channel_desc"
                                                                ),
                                                                t!("app.common.delete"),
                                                                move |window, cx| {
                                                                    with_store(
                                                                        &store_confirm,
                                                                        cx,
                                                                        |s, cx| {
                                                                            s.delete_channel(
                                                                                cid, &etag, true,
                                                                                window, cx,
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
                                        .loading(ch_busy)
                                        .into_any_element()
                                    }),
                                    cx.listener(move |this, _, _, cx| {
                                        this.channels.target = Some(ManagedTarget::Channel(cid));
                                        this.channels.hydrated_key.clear();
                                        cx.notify();
                                    }),
                                )
                            })),
                    )
                    .when(can_create_ch || can_create_temp, |col| {
                        col.child(
                            div()
                                .mt_3()
                                .pt_3()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child({
                                    let on_new_channel = cx.listener(move |this, _, window, cx| {
                                        this.open_create_channel_dialog(
                                            selected_group,
                                            can_create_ch,
                                            can_create_temp,
                                            window,
                                            cx,
                                        );
                                    });
                                    hover_labeled_button(
                                        "mgmt-new-channel",
                                        HoverButtonKind::Ghost,
                                        IconName::Plus,
                                        t!("app.server_settings.channels.new_channel"),
                                        Size::Medium,
                                        false,
                                        move |btn| btn.w_full().on_click(on_new_channel),
                                    )
                                }),
                        )
                    }),
            )
            // Column 3: Borderless inspector for the selected group or channel.
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .pl_4()
                    .gap_4()
                    .when_some(target, |col, active_target| {
                        let (can_manage_target, show_acl_tab) = match active_target {
                            ManagedTarget::Group(gid) => {
                                let is_private = snap
                                    .group_by_id(gid)
                                    .is_some_and(|g| g.visibility == Visibility::Private);
                                let can_manage = snap.has_group_perm(gid, Permission::GroupManage);
                                (can_manage, is_private && can_manage)
                            }
                            ManagedTarget::Channel(cid) => {
                                let is_private = snap
                                    .channel_by_id(cid)
                                    .is_some_and(|c| c.visibility == Visibility::Private);
                                let can_manage =
                                    snap.has_channel_perm(cid, Permission::ChannelManage);
                                let can_invite =
                                    snap.has_channel_perm(cid, Permission::ChannelInvite);
                                (can_manage, is_private && (can_manage || can_invite))
                            }
                        };
                        let active_sub_tab = if show_acl_tab {
                            if !can_manage_target {
                                1
                            } else {
                                self.channels.sub_tab.min(1)
                            }
                        } else {
                            0
                        };

                        col.child(
                            TabBar::new("channels-inspector-tabs")
                                .underline()
                                .selected_index(active_sub_tab)
                                .on_click(cx.listener(|this, idx, _, cx| {
                                    this.channels.sub_tab = *idx;
                                    cx.notify();
                                }))
                                .child(
                                    Tab::new().label(t!("app.server_settings.channels.tab_basic")),
                                )
                                .when(show_acl_tab, |bar| {
                                    bar.child(
                                        Tab::new()
                                            .label(t!("app.server_settings.channels.tab_acl")),
                                    )
                                }),
                        )
                        .child(if active_sub_tab == 0 {
                            match active_target {
                                ManagedTarget::Group(gid) => {
                                    if let Some(group) = snap.group_by_id(gid) {
                                        self.render_group_editor(group, can_manage_target, cx)
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }
                                }
                                ManagedTarget::Channel(cid) => {
                                    if let Some(ch) = snap.channel_by_id(cid) {
                                        self.render_channel_editor(ch, can_manage_target, cx)
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }
                                }
                            }
                        } else {
                            self.render_acl_editor(snap, active_target, &store, cx)
                                .into_any_element()
                        })
                    })
                    .when(target.is_none(), |col| {
                        col.child(
                            div()
                                .py_6()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("app.server_settings.channels.select_item_hint")),
                        )
                    }),
            )
    }
}

// Renders one crisp 32px selectable list item inside the Groups or Channels columns with an
// optional trailing status badge and delete icon button.
#[allow(clippy::too_many_arguments)]
fn list_item_row(
    id: (&'static str, u64),
    icon: IconName,
    label: String,
    active: bool,
    emphasized: bool,
    badge: Option<gpui_kit::AnyElement>,
    trailing_action: Option<gpui_kit::AnyElement>,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    hover_surface(id, move |t, cx| {
        h_flex()
            .id(id)
            .w_full()
            .h_8()
            .px_2()
            .gap_1p5()
            .items_center()
            .justify_between()
            .rounded_md()
            .cursor_pointer()
            .bg(if active {
                interactive_selected_bg(false, cx)
            } else {
                lerp_oklab(cx.theme().transparent, interactive_hover_bg(false, cx), t)
            })
            .on_click(on_click)
            .child(
                div().flex_1().min_w_0().child(
                    IconLabel::new(icon, label)
                        .small()
                        .icon_color(if active {
                            cx.theme().foreground
                        } else {
                            cx.theme().muted_foreground
                        })
                        .text_color(if active {
                            cx.theme().foreground
                        } else {
                            cx.theme().muted_foreground
                        })
                        .when(emphasized, |lbl| lbl.font_semibold()),
                ),
            )
            .when_some(badge, |row, el| row.child(el))
            .when_some(trailing_action, |row, action| row.child(action))
    })
    .enabled(!active)
}
