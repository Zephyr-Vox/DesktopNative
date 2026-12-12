//! Three-column Groups, Channels, and ACL management workspace inside Server Settings:
//! Column 1 lists channel groups (+ Ungrouped), Column 2 lists channels inside the selected
//! group, and Column 3 edits the selected group or channel's general properties and ACLs.

use crate::app::{AppStore, PendingOp, with_store};
use crate::model::*;
use crate::ui::common::{
    IconLabel, labeled_button, labeled_button_loading, render_list_skeleton, secondary_tag,
    warning_tag,
};
use crate::ui::dialogs::{
    dialog_field, dialog_form, open_confirm_dialog, standard_dialog, standard_dialog_footer_loading,
};
use crate::ui::select_items::{
    MemberOption, ParentGroupOption, RoleOption, build_member_options_from_summaries,
    build_parent_group_options, build_role_options,
};
use crate::ui::server_settings::ServerSettingsView;
use crate::ui::tokens::{HEADER_HEIGHT, SETTINGS_SELECT_MENU_MAX_HEIGHT, group_label};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size, StyledExt as _, TITLE_BAR_HEIGHT,
    WindowExt as _,
    alert::Alert,
    button::{
        Button, ButtonVariant, ButtonVariants as _, Toggle, ToggleGroup, ToggleVariants as _,
    },
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    radio::{Radio, RadioGroup},
    select::{SearchableVec, Select, SelectEvent, SelectState},
    spinner::Spinner,
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex, window_paddings,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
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

    // Hydrates editor inputs, group selection, and searchable dropdowns from the latest snapshot.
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
        let can_create_ch = snap.has_server_perm(Permission::ChannelCreate);
        let can_create_temp = snap.has_server_perm(Permission::ChannelCreateTemporary);
        let selected_group = self.channels.selected_group;
        let target = self.channels.target;

        let groups = snap.sorted_groups();
        let channels_in_bucket: Vec<&Channel> = match selected_group {
            Some(gid) => snap.sorted_channels_in_group(gid),
            None => snap.sorted_ungrouped_channels(),
        };

        // Compute exact inner viewport height so the 3-column dividers reach the bottom edge
        // cleanly without overflowing `SettingPage`'s virtual list and triggering a scrollbar.
        let wp = window_paddings(window);
        let conflict_h = if self.store.read(cx).precondition_conflict() {
            px(40.)
        } else {
            px(0.)
        };
        let plaintext_h = if self
            .store
            .read(cx)
            .active_server()
            .is_some_and(|p| !p.card.tls)
        {
            px(28.)
        } else {
            px(0.)
        };
        let chrome_h = wp.top
            + wp.bottom
            + TITLE_BAR_HEIGHT
            + HEADER_HEIGHT
            + px(100.)
            + conflict_h
            + plaintext_h;
        let workspace_min_h = (window.viewport_size().height - chrome_h).max(px(360.));

        h_flex()
            .w_full()
            .min_h(workspace_min_h)
            .items_stretch()
            // Column 1: Groups list + Ungrouped bucket + bottom-pinned "+ New Group" button.
            .child(
                v_flex()
                    .w(px(196.))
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
                                let has_children = !snap.sorted_channels_in_group(gid).is_empty();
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
                                    Some(
                                        Button::new(("mgmt-grp-del", gid.raw() as u64))
                                            .ghost()
                                            .danger()
                                            .xsmall()
                                            .flex_shrink_0()
                                            .loading(group_busy)
                                            .disabled(has_children)
                                            .when(has_children, |btn| {
                                                btn.tooltip(t!(
                                                    "app.server_settings.channels.group_not_empty"
                                                ))
                                            })
                                            .icon(Icon::new(IconName::Trash))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click({
                                                let store = store.clone();
                                                let group_name = group.name.clone();
                                                move |_, window, cx| {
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
                                                                        gid, &etag, true, window,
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
                                            .into_any_element(),
                                    ),
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.channels.selected_group = Some(gid);
                                        this.channels.target = Some(ManagedTarget::Group(gid));
                                        this.channels.hydrated_key.clear();
                                        cx.notify();
                                    },
                                ))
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
                                            cx,
                                        )
                                        .on_click(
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
                                .child(
                                    labeled_button(
                                        "mgmt-new-group",
                                        IconName::Plus,
                                        t!("app.server_settings.channels.new_group"),
                                        Size::Medium,
                                    )
                                    .ghost()
                                    .w_full()
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.open_create_group_dialog(window, cx);
                                        },
                                    )),
                                ),
                        )
                    }),
            )
            // Column 2: Channels inside the selected group + bottom-pinned "+ New Channel" button.
            .child(
                v_flex()
                    .w(px(216.))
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
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!("app.server_settings.channels.empty_channels")),
                                )
                            })
                            .children(channels_in_bucket.into_iter().map(|ch| {
                                let cid = ch.id;
                                let etag = ch.etag();
                                let selected = target == Some(ManagedTarget::Channel(cid));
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
                                    Some(
                                        Button::new(("mgmt-ch-del", cid.raw() as u64))
                                            .ghost()
                                            .danger()
                                            .xsmall()
                                            .flex_shrink_0()
                                            .loading(ch_busy)
                                            .icon(Icon::new(IconName::Trash))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click({
                                                let store = store.clone();
                                                let ch_name = ch.name.clone();
                                                move |_, window, cx| {
                                                    let store_confirm = store.clone();
                                                    let etag = etag.clone();
                                                    open_confirm_dialog(
                                                        store.clone(),
                                                        PendingOp::ChannelMutate(cid),
                                                        "confirm-del-channel",
                                                        t!("app.confirm.delete_channel_title"),
                                                        Some(ch_name.clone().into()),
                                                        t!("app.confirm.delete_channel_desc"),
                                                        t!("app.common.delete"),
                                                        move |window, cx| {
                                                            with_store(
                                                                &store_confirm,
                                                                cx,
                                                                |s, cx| {
                                                                    s.delete_channel(
                                                                        cid, &etag, true, window,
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
                                            .into_any_element(),
                                    ),
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.channels.target = Some(ManagedTarget::Channel(cid));
                                        this.channels.hydrated_key.clear();
                                        cx.notify();
                                    },
                                ))
                            })),
                    )
                    .when(can_create_ch || can_create_temp, |col| {
                        col.child(
                            div()
                                .mt_3()
                                .pt_3()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child(
                                    labeled_button(
                                        "mgmt-new-channel",
                                        IconName::Plus,
                                        t!("app.server_settings.channels.new_channel"),
                                        Size::Medium,
                                    )
                                    .ghost()
                                    .w_full()
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_create_channel_dialog(
                                                selected_group,
                                                can_create_ch,
                                                can_create_temp,
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                ),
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
                        col.child(
                            TabBar::new("channels-inspector-tabs")
                                .underline()
                                .selected_index(self.channels.sub_tab)
                                .on_click(cx.listener(|this, idx, _, cx| {
                                    this.channels.sub_tab = *idx;
                                    cx.notify();
                                }))
                                .child(
                                    Tab::new().label(t!("app.server_settings.channels.tab_basic")),
                                )
                                .child(
                                    Tab::new().label(t!("app.server_settings.channels.tab_acl")),
                                ),
                        )
                        .child(if self.channels.sub_tab == 0 {
                            match active_target {
                                ManagedTarget::Group(gid) => {
                                    if let Some(group) = snap.group_by_id(gid) {
                                        self.render_group_editor(group, cx).into_any_element()
                                    } else {
                                        div().into_any_element()
                                    }
                                }
                                ManagedTarget::Channel(cid) => {
                                    if let Some(ch) = snap.channel_by_id(cid) {
                                        self.render_channel_editor(ch, cx).into_any_element()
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

    // Opens the standardized native dialog to create a new channel group.
    fn open_create_group_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.server_settings.channels.group_name_placeholder").to_string())
        });
        let position_input = cx.new(|cx| InputState::new(window, cx).default_value("10"));
        let body = cx.new(|_| CreateGroupDialogBody {
            store: self.store.clone(),
            name_input,
            position_input,
            visibility: Visibility::Public,
        });
        let view = cx.entity().clone();
        let store = self.store.clone();
        let title: SharedString = t!("app.server_settings.channels.new_group").into();

        window.open_dialog(cx, move |dialog, _, cx| {
            let loading = store.read(cx).is_pending(&PendingOp::CreateGroup);
            let body_save = body.clone();
            let store_save = store.clone();
            let view_save = view.clone();
            standard_dialog(dialog, title.clone(), None, body.clone()).footer(
                standard_dialog_footer_loading(
                    "new-group-cancel",
                    "new-group-confirm",
                    t!("app.common.create"),
                    ButtonVariant::Primary,
                    loading,
                    move |window, cx| {
                        let (name, position, visibility) = {
                            let st = body_save.read(cx);
                            let name = st.name_input.read(cx).value().trim().to_string();
                            let pos = st
                                .position_input
                                .read(cx)
                                .value()
                                .parse::<i32>()
                                .unwrap_or(10);
                            (name, pos, st.visibility)
                        };
                        let final_name = if name.is_empty() {
                            t!("app.server_settings.channels.new_group").to_string()
                        } else {
                            name
                        };
                        let view_after = view_save.clone();
                        store_save.update(cx, |s, cx| {
                            s.create_group(
                                CreateGroupInput {
                                    name: final_name,
                                    position,
                                    visibility,
                                },
                                window,
                                cx,
                                move |group, _, cx| {
                                    view_after.update(cx, |this, cx| {
                                        this.channels.selected_group = Some(group.id);
                                        this.channels.target = Some(ManagedTarget::Group(group.id));
                                        this.channels.hydrated_key.clear();
                                        cx.notify();
                                    });
                                },
                            );
                        });
                    },
                ),
            )
        });
    }

    // Opens the standardized native dialog to create a channel (including optional Temporary Voice).
    fn open_create_channel_dialog(
        &self,
        parent_group: Option<SnowflakeId>,
        can_create_ch: bool,
        can_create_temp: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("app.server_settings.channels.name_placeholder").to_string())
        });
        let capacity_input = cx.new(|cx| InputState::new(window, cx).default_value("64"));
        let temp_only = !can_create_ch && can_create_temp;
        let body = cx.new(|_| CreateChannelDialogBody {
            store: self.store.clone(),
            name_input,
            capacity_input,
            mode: ChannelMode::Voice,
            temporary: temp_only,
            visibility: Visibility::Public,
            can_create_permanent: can_create_ch,
            can_create_temporary: can_create_temp,
        });
        let view = cx.entity().clone();
        let store = self.store.clone();
        let group_desc: Option<SharedString> =
            self.store
                .read(cx)
                .snapshot()
                .map(|snap| match parent_group {
                    Some(gid) => snap
                        .group_by_id(gid)
                        .map(|g| g.name.clone().into())
                        .unwrap_or_else(|| t!("app.common.ungrouped").into()),
                    None => t!("app.common.ungrouped").into(),
                });
        let title: SharedString = t!("app.server_settings.channels.new_channel").into();

        window.open_dialog(cx, move |dialog, _, cx| {
            let loading = store.read(cx).is_pending(&PendingOp::CreateChannel);
            let body_save = body.clone();
            let store_save = store.clone();
            let view_save = view.clone();
            standard_dialog(dialog, title.clone(), group_desc.clone(), body.clone()).footer(
                standard_dialog_footer_loading(
                    "new-ch-cancel",
                    "new-ch-confirm",
                    t!("app.common.create"),
                    ButtonVariant::Primary,
                    loading,
                    move |window, cx| {
                        let (name, mode, temporary, visibility, capacity) = {
                            let st = body_save.read(cx);
                            let name = st.name_input.read(cx).value().trim().to_string();
                            let cap = st
                                .capacity_input
                                .read(cx)
                                .value()
                                .parse::<u16>()
                                .unwrap_or(64)
                                .clamp(1, 256);
                            let temp = st.mode == ChannelMode::Voice && st.temporary;
                            (name, st.mode, temp, st.visibility, cap)
                        };
                        let final_name = if name.is_empty() {
                            t!("app.server_settings.channels.new_channel").to_string()
                        } else {
                            name
                        };
                        let view_after = view_save.clone();
                        store_save.update(cx, |s, cx| {
                            s.create_channel(
                                CreateChannelInput {
                                    group_id: parent_group,
                                    name: final_name,
                                    mode,
                                    temporary,
                                    visibility,
                                    capacity,
                                    position: 10,
                                    pinned: false,
                                },
                                window,
                                cx,
                                move |ch, _, cx| {
                                    view_after.update(cx, |this, cx| {
                                        this.channels.selected_group = ch.group_id;
                                        this.channels.target = Some(ManagedTarget::Channel(ch.id));
                                        this.channels.hydrated_key.clear();
                                        cx.notify();
                                    });
                                },
                            );
                        });
                    },
                ),
            )
        });
    }

    // Renders the borderless general settings form for a selected group with Save pinned bottom-right.
    fn render_group_editor(
        &self,
        group: &ChannelGroup,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let gid = group.id;
        let etag = group.etag();
        let busy = self.store.read(cx).is_pending(&PendingOp::GroupMutate(gid));

        v_flex()
            .flex_1()
            .w_full()
            .justify_between()
            .gap_4()
            .child(
                v_flex()
                    .w_full()
                    .gap_4()
                    .child(setting_field_row(
                        t!("app.server_settings.channels.name"),
                        Input::new(&self.channels.name_input).w_64().disabled(busy),
                    ))
                    .child(
                        div()
                            .pt_4()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(setting_field_row(
                                t!("app.server_settings.channels.position"),
                                Input::new(&self.channels.position_input)
                                    .w_64()
                                    .disabled(busy),
                            )),
                    )
                    .child(
                        div()
                            .pt_4()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(setting_field_row(
                                t!("app.server_settings.channels.visibility"),
                                self.render_visibility_picker(busy, cx),
                            )),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .items_center()
                    .pt_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("grp-save-btn")
                            .primary()
                            .loading(busy)
                            .label(t!("app.common.save"))
                            .on_click(cx.listener(move |this, _, window, cx| {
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
                            })),
                    ),
            )
    }

    // Renders the borderless general settings form for a selected channel with Save pinned bottom-right.
    fn render_channel_editor(&self, channel: &Channel, cx: &mut Context<Self>) -> impl IntoElement {
        let cid = channel.id;
        let etag = channel.etag();
        let busy = self
            .store
            .read(cx)
            .is_pending(&PendingOp::ChannelMutate(cid));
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
                    .gap_4()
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
                        Input::new(&self.channels.name_input).w_64().disabled(busy),
                    ))
                    .child(
                        v_flex()
                            .w_full()
                            .gap_2()
                            .pt_4()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(setting_field_row(
                                t!("app.server_settings.channels.parent_group"),
                                div().w_64().flex_shrink_0().child(
                                    Select::new(&self.channels.parent_group_select)
                                        .w_full()
                                        .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                        .disabled(busy)
                                        .highlight_matches(true)
                                        .search_placeholder(
                                            t!("app.common.search_group").to_string(),
                                        ),
                                ),
                            ))
                            .when(moving_group, |box_el| {
                                box_el.child(Alert::warning(
                                    "move-group-warn",
                                    t!("app.server_settings.channels.move_group_warning")
                                        .to_string(),
                                ))
                            }),
                    )
                    .child(
                        div()
                            .pt_4()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(setting_field_row(
                                t!("app.server_settings.channels.visibility"),
                                self.render_visibility_picker(busy, cx),
                            )),
                    )
                    .when(channel.mode == ChannelMode::Voice, |col| {
                        col.child(
                            div()
                                .pt_4()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .child(setting_field_row(
                                    t!("app.server_settings.channels.capacity"),
                                    Input::new(&self.channels.capacity_input)
                                        .w_64()
                                        .disabled(busy),
                                )),
                        )
                    })
                    .child(
                        div()
                            .pt_4()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(setting_field_row(
                                t!("app.server_settings.channels.position"),
                                Input::new(&self.channels.position_input)
                                    .w_64()
                                    .disabled(busy),
                            )),
                    )
                    .child(
                        div()
                            .pt_4()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(setting_field_row(
                                t!("app.common.pinned"),
                                Switch::new("ch-pinned-switch")
                                    .checked(self.channels.pinned)
                                    .disabled(busy)
                                    .on_change(cx.listener(|this, val, _, cx| {
                                        this.channels.pinned = *val;
                                        cx.notify();
                                    })),
                            )),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .items_center()
                    .pt_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("ch-save-btn")
                            .primary()
                            .loading(busy)
                            .label(t!("app.common.save"))
                            .on_click(cx.listener(move |this, _, window, cx| {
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
                                this.channels.selected_group = group_id;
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
                            })),
                    ),
            )
    }

    // Renders the Private ACL allowlist manager for a group or channel.
    fn render_acl_editor(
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
        let (entries, etag, has_private_parent, acl_busy) = match target {
            ManagedTarget::Group(gid) => {
                let etag = snap.group_by_id(gid).map(|g| g.etag()).unwrap_or_default();
                let entries = store
                    .read(cx)
                    .group_access_resource(gid)
                    .and_then(|res| res.data().cloned());
                let busy = store.read(cx).is_pending(&PendingOp::GroupAclMutate(gid));
                (entries, etag, false, busy)
            }
            ManagedTarget::Channel(cid) => {
                let ch = snap.channel_by_id(cid);
                let etag = ch.map(|c| c.etag()).unwrap_or_default();
                let priv_parent = ch
                    .and_then(|c| c.group_id)
                    .and_then(|gid| snap.group_by_id(gid))
                    .is_some_and(|g| g.visibility == Visibility::Private);
                let entries = store
                    .read(cx)
                    .channel_access_resource(cid)
                    .and_then(|res| res.data().cloned());
                let busy = store.read(cx).is_pending(&PendingOp::ChannelAclMutate(cid));
                (entries, etag, priv_parent, busy)
            }
        };
        let grant_parent = self.channels.grant_parent;

        v_flex()
            .flex_1()
            .w_full()
            .gap_4()
            .child(
                v_flex()
                    .w_full()
                    .gap_4()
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
                            .child(
                                div().w_56().flex_shrink_0().child(
                                    Select::new(&self.channels.acl_role_select)
                                        .w_full()
                                        .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                        .disabled(acl_busy)
                                        .highlight_matches(true)
                                        .search_placeholder(
                                            t!("app.common.search_role").to_string(),
                                        ),
                                ),
                            )
                            .child(
                                labeled_button_loading(
                                    "acl-grant-role-btn",
                                    IconName::Plus,
                                    t!("app.common.add"),
                                    Size::Medium,
                                    acl_busy,
                                )
                                .outline()
                                .disabled(self.channels.acl_role_key.is_none() || acl_busy)
                                .on_click({
                                    let store = store.clone();
                                    let etag = etag.clone();
                                    let role_key = self.channels.acl_role_key.clone();
                                    move |_, window, cx| {
                                        let Some(role_key) = role_key.clone() else {
                                            return;
                                        };
                                        let principal = AccessPrincipal::Role(role_key);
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
                                }),
                            ),
                    ))
                    .child(setting_field_row(
                        t!("app.server_settings.channels.acl_add_user"),
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().w_56().flex_shrink_0().child(
                                    Select::new(&self.channels.acl_member_select)
                                        .w_full()
                                        .menu_max_h(SETTINGS_SELECT_MENU_MAX_HEIGHT)
                                        .disabled(acl_busy)
                                        .highlight_matches(true)
                                        .search_placeholder(
                                            t!("app.common.search_member").to_string(),
                                        ),
                                ),
                            )
                            .child(
                                labeled_button(
                                    "acl-grant-user-btn",
                                    IconName::Plus,
                                    t!("app.common.add"),
                                    Size::Medium,
                                )
                                .outline()
                                .disabled(self.channels.acl_member_id.is_none() || acl_busy)
                                .on_click({
                                    let store = store.clone();
                                    let etag = etag.clone();
                                    let uid = self.channels.acl_member_id;
                                    move |_, window, cx| {
                                        let Some(uid) = uid else {
                                            return;
                                        };
                                        let principal = AccessPrincipal::User(uid);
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
                                }),
                            ),
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .pt_4()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(match entries {
                        None => render_list_skeleton(3, false, cx).into_any_element(),
                        Some(entries) => v_flex()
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
                                    AccessPrincipal::User(uid) => snap
                                        .user_by_id(*uid)
                                        .map(|u| u.nickname.clone())
                                        .unwrap_or_else(|| uid.to_string()),
                                };
                                let store = store.clone();
                                let etag = etag.clone();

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
                                            .line_height(px(20.))
                                            .truncate()
                                            .text_sm()
                                            .child(label),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .flex_shrink_0()
                                            .when(acl_busy && idx == 0, |row| {
                                                row.child(
                                                    Spinner::new()
                                                        .xsmall()
                                                        .color(cx.theme().primary),
                                                )
                                            })
                                            .child(
                                                labeled_button(
                                                    ("acl-del", access_id.raw() as u64),
                                                    IconName::Trash,
                                                    t!("app.common.remove"),
                                                    Size::Small,
                                                )
                                                .danger()
                                                .outline()
                                                .disabled(acl_busy)
                                                .on_click(move |_, window, cx| {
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
                                                }),
                                            ),
                                    )
                            }))
                            .into_any_element(),
                    }),
            )
    }

    // Renders the Public / Private visibility segmented toggle for two-column setting rows.
    fn render_visibility_picker(&self, disabled: bool, cx: &mut Context<Self>) -> impl IntoElement {
        ToggleGroup::new("ch-visibility-group")
            .outline()
            .segmented()
            .single()
            .disabled(disabled)
            .child(
                Toggle::new("vis-public")
                    .px_3()
                    .label(t!("app.common.public"))
                    .checked(self.channels.visibility == Visibility::Public),
            )
            .child(
                Toggle::new("vis-private")
                    .px_3()
                    .label(t!("app.common.private"))
                    .checked(self.channels.visibility == Visibility::Private),
            )
            .on_click(cx.listener(|this, checks: &Vec<bool>, _, cx| {
                if checks.first().copied().unwrap_or(false) {
                    this.channels.visibility = Visibility::Public;
                    cx.notify();
                } else if checks.get(1).copied().unwrap_or(false) {
                    this.channels.visibility = Visibility::Private;
                    cx.notify();
                }
            }))
    }
}

// Stateful body view for the native Create Group dialog.
struct CreateGroupDialogBody {
    store: Entity<AppStore>,
    name_input: Entity<InputState>,
    position_input: Entity<InputState>,
    visibility: Visibility,
}

impl Render for CreateGroupDialogBody {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vis = self.visibility;
        let loading = self.store.read(cx).is_pending(&PendingOp::CreateGroup);
        dialog_form()
            .child(dialog_field(
                t!("app.server_settings.channels.name"),
                Input::new(&self.name_input).disabled(loading),
            ))
            .child(dialog_field(
                t!("app.server_settings.channels.visibility"),
                ToggleGroup::new("new-grp-vis-group")
                    .outline()
                    .segmented()
                    .single()
                    .disabled(loading)
                    .child(
                        Toggle::new("new-grp-vis-pub")
                            .px_3()
                            .label(t!("app.common.public"))
                            .checked(vis == Visibility::Public),
                    )
                    .child(
                        Toggle::new("new-grp-vis-priv")
                            .px_3()
                            .label(t!("app.common.private"))
                            .checked(vis == Visibility::Private),
                    )
                    .on_click(cx.listener(|this, checks: &Vec<bool>, _, cx| {
                        if checks.first().copied().unwrap_or(false) {
                            this.visibility = Visibility::Public;
                            cx.notify();
                        } else if checks.get(1).copied().unwrap_or(false) {
                            this.visibility = Visibility::Private;
                            cx.notify();
                        }
                    })),
            ))
            .child(dialog_field(
                t!("app.server_settings.channels.position"),
                Input::new(&self.position_input).disabled(loading),
            ))
    }
}

const CHANNEL_MODES: [ChannelMode; 3] = [
    ChannelMode::Voice,
    ChannelMode::Text,
    ChannelMode::Announcement,
];

// Stateful body view for the native Create Channel dialog with integrated Temporary Voice option.
struct CreateChannelDialogBody {
    store: Entity<AppStore>,
    name_input: Entity<InputState>,
    capacity_input: Entity<InputState>,
    mode: ChannelMode,
    temporary: bool,
    visibility: Visibility,
    can_create_permanent: bool,
    can_create_temporary: bool,
}

impl Render for CreateChannelDialogBody {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode_idx = CHANNEL_MODES.iter().position(|m| *m == self.mode);
        let is_voice = self.mode == ChannelMode::Voice;
        let vis = self.visibility;
        let loading = self.store.read(cx).is_pending(&PendingOp::CreateChannel);
        let temp_locked = !self.can_create_permanent && self.can_create_temporary;

        dialog_form()
            .child(dialog_field(
                t!("app.server_settings.channels.name"),
                Input::new(&self.name_input).disabled(loading),
            ))
            .child(dialog_field(
                t!("app.server_settings.channels.mode"),
                RadioGroup::horizontal("new-ch-mode-group")
                    .selected_index(mode_idx)
                    .disabled(temp_only_lock(temp_locked) || loading)
                    .on_change(cx.listener(|this, idx, _, cx| {
                        if let Some(&mode) = CHANNEL_MODES.get(*idx) {
                            this.mode = mode;
                            if mode != ChannelMode::Voice {
                                this.temporary = false;
                            }
                            cx.notify();
                        }
                    }))
                    .children(CHANNEL_MODES.into_iter().enumerate().map(|(idx, mode)| {
                        let label = match mode {
                            ChannelMode::Voice => t!("app.channel.mode_voice"),
                            ChannelMode::Text => t!("app.channel.mode_text"),
                            ChannelMode::Announcement => t!("app.channel.mode_announcement"),
                        };
                        Radio::new(("new-ch-mode", idx)).label(label.to_string())
                    })),
            ))
            .when(is_voice && self.can_create_temporary, |col| {
                col.child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_medium()
                                        .child(t!("app.server_settings.channels.temporary_voice")),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .line_height(px(16.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!(
                                            "app.server_settings.channels.temporary_voice_desc"
                                        )),
                                ),
                        )
                        .child(
                            Switch::new("new-ch-temp-switch")
                                .checked(self.temporary)
                                .disabled(temp_locked || loading)
                                .on_change(cx.listener(|this, val, _, cx| {
                                    this.temporary = *val;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(dialog_field(
                t!("app.server_settings.channels.visibility"),
                ToggleGroup::new("new-ch-vis-group")
                    .outline()
                    .segmented()
                    .single()
                    .disabled(loading)
                    .child(
                        Toggle::new("new-ch-vis-pub")
                            .px_3()
                            .label(t!("app.common.public"))
                            .checked(vis == Visibility::Public),
                    )
                    .child(
                        Toggle::new("new-ch-vis-priv")
                            .px_3()
                            .label(t!("app.common.private"))
                            .checked(vis == Visibility::Private),
                    )
                    .on_click(cx.listener(|this, checks: &Vec<bool>, _, cx| {
                        if checks.first().copied().unwrap_or(false) {
                            this.visibility = Visibility::Public;
                            cx.notify();
                        } else if checks.get(1).copied().unwrap_or(false) {
                            this.visibility = Visibility::Private;
                            cx.notify();
                        }
                    })),
            ))
            .when(is_voice, |col| {
                col.child(dialog_field(
                    t!("app.server_settings.channels.capacity"),
                    Input::new(&self.capacity_input).disabled(loading),
                ))
            })
    }
}

// Helper for readable RadioGroup disabling when the actor may only create temporary voice channels.
fn temp_only_lock(temp_only: bool) -> bool {
    temp_only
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
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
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
            cx.theme().sidebar_accent
        } else {
            cx.theme().transparent
        })
        .hover(|s| s.bg(cx.theme().sidebar_accent))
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
}

// Renders a standard two-column `Settings` form row (label on the left, control on the right).
fn setting_field_row(
    label: impl Into<gpui_kit::SharedString>,
    control: impl IntoElement,
) -> impl IntoElement {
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
                .child(label.into()),
        )
        .child(control)
}
