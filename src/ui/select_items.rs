//! Reusable searchable [`gpui_kit::component::select::Select`] option types and list builders
//! for scopes, members, roles, and channel groups across Server Settings and modal dialogs.

use crate::ui::components::IconLabel;
use client_core::model::{
    ChannelMode, Role, ScopeRef, ServerSnapshot, SnowflakeId, UserDetail, UserSummary,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::select::{SearchableVec, SelectGroup, SelectItem};
use gpui_kit::{AnyElement, App, IntoElement, SharedString, Window};
use rust_i18n::t;

/// Searchable dropdown item representing a server, group, or channel [`ScopeRef`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeOption {
    /// Target scope value committed on selection.
    pub scope: ScopeRef,
    /// Lucide vector icon identifying the scope type (server, group, or channel mode).
    pub icon: IconName,
    /// Human-readable title displayed in the dropdown and trigger.
    pub label: SharedString,
    /// Extra search keywords (e.g. scope category) matched during incremental filtering.
    pub search_text: SharedString,
}

impl SelectItem for ScopeOption {
    type Value = ScopeRef;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(
            IconLabel::new(self.icon, self.label.clone())
                .small()
                .into_any_element(),
        )
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        IconLabel::new(self.icon, self.label.clone()).small()
    }

    fn render_highlighted(&self, _query: &str, _: &mut Window, _: &mut App) -> impl IntoElement {
        IconLabel::new(self.icon, self.label.clone()).small()
    }

    fn value(&self) -> &Self::Value {
        &self.scope
    }

    fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty()
            || self.label.to_lowercase().contains(&q)
            || self.search_text.to_lowercase().contains(&q)
    }
}

/// Builds sectioned, searchable scope groups (`Server`, `Groups`, `Channels`) from a server snapshot.
pub fn build_scope_groups(snap: &ServerSnapshot) -> SearchableVec<SelectGroup<ScopeOption>> {
    let server_label: SharedString = t!("app.server_settings.rbac.scope_server").into();
    let group_header: SharedString = t!("app.server_settings.rbac.scope_group").into();
    let channel_header: SharedString = t!("app.server_settings.rbac.scope_channel").into();

    let mut sections = vec![SelectGroup::new(server_label.clone()).item(ScopeOption {
        scope: ScopeRef::server(),
        icon: IconName::Globe,
        label: server_label.clone(),
        search_text: format!("{server_label} server global").into(),
    })];

    let groups: Vec<ScopeOption> = snap
        .sorted_groups()
        .into_iter()
        .map(|g| ScopeOption {
            scope: ScopeRef::group(g.id),
            icon: IconName::Folder,
            label: g.name.clone().into(),
            search_text: format!("{group_header} {}", g.name).into(),
        })
        .collect();
    if !groups.is_empty() {
        sections.push(SelectGroup::new(group_header).items(groups));
    }

    let channels: Vec<ScopeOption> = snap
        .channels
        .iter()
        .map(|ch| {
            let icon = match ch.mode {
                ChannelMode::Voice => IconName::Volume2,
                ChannelMode::Text => IconName::Hash,
                ChannelMode::Announcement => IconName::Megaphone,
            };
            ScopeOption {
                scope: ScopeRef::channel(ch.id),
                icon,
                label: ch.name.clone().into(),
                search_text: format!("{channel_header} {}", ch.name).into(),
            }
        })
        .collect();
    if !channels.is_empty() {
        sections.push(SelectGroup::new(channel_header).items(channels));
    }

    SearchableVec::new(sections)
}

/// Computes a lightweight fingerprint for syncing scope dropdowns only when topology or locale changes.
pub fn scope_sync_key(snap: &ServerSnapshot, locale_tag: &str) -> String {
    let mut key = format!("{locale_tag}:{}", snap.server_name);
    for g in snap.sorted_groups() {
        key.push('|');
        key.push_str(&g.id.to_string());
        key.push(':');
        key.push_str(&g.name);
    }
    for ch in &snap.channels {
        key.push('/');
        key.push_str(&ch.id.to_string());
        key.push(':');
        key.push_str(&ch.name);
    }
    key
}

/// Searchable dropdown item representing a server member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberOption {
    /// Target user Snowflake ID.
    pub user_id: SnowflakeId,
    /// Display label shown in the dropdown and trigger.
    pub label: SharedString,
    /// Combined nickname and username text matched during search.
    pub search_text: SharedString,
}

impl SelectItem for MemberOption {
    type Value = SnowflakeId;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.user_id
    }

    fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty() || self.search_text.to_lowercase().contains(&q)
    }
}

/// Builds searchable member options from public [`UserSummary`] entries.
pub fn build_member_options_from_summaries(
    users: &[UserSummary],
    exclude_user_id: Option<SnowflakeId>,
) -> SearchableVec<MemberOption> {
    let items: Vec<MemberOption> = users
        .iter()
        .filter(|u| exclude_user_id != Some(u.id))
        .map(|u| MemberOption {
            user_id: u.id,
            label: u.nickname.clone().into(),
            search_text: u.nickname.clone().into(),
        })
        .collect();
    SearchableVec::new(items)
}

/// Builds searchable member options from admin [`UserDetail`] records (`Nickname (@username)`).
pub fn build_member_options_from_details(
    users: &[UserDetail],
    exclude_user_id: Option<SnowflakeId>,
    exclude_banned: bool,
) -> SearchableVec<MemberOption> {
    let items: Vec<MemberOption> = users
        .iter()
        .filter(|u| exclude_user_id != Some(u.id) && (!exclude_banned || !u.banned))
        .map(|u| {
            let label = format!("{} (@{})", u.nickname, u.username);
            MemberOption {
                user_id: u.id,
                label: label.clone().into(),
                search_text: format!("{} {}", u.nickname, u.username).into(),
            }
        })
        .collect();
    SearchableVec::new(items)
}

/// Searchable dropdown item representing a server role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleOption {
    /// Immutable role key (`admin`, `moderator`, `member`, ...).
    pub role_key: String,
    /// Display label shown in the dropdown and trigger.
    pub label: SharedString,
    /// Combined display name and key matched during search.
    pub search_text: SharedString,
}

impl SelectItem for RoleOption {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.role_key
    }

    fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty() || self.search_text.to_lowercase().contains(&q)
    }
}

/// Builds searchable role options from a filtered slice of [`Role`] references.
pub fn build_role_options<'a>(
    roles: impl IntoIterator<Item = &'a Role>,
) -> SearchableVec<RoleOption> {
    let items: Vec<RoleOption> = roles
        .into_iter()
        .map(|role| RoleOption {
            role_key: role.key.clone(),
            label: format!("{} ({})", role.display_name, role.key).into(),
            search_text: format!("{} {}", role.display_name, role.key).into(),
        })
        .collect();
    SearchableVec::new(items)
}

/// Searchable dropdown item representing an optional parent channel group (`None` = Ungrouped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentGroupOption {
    /// Target parent group ID, or `None` for ungrouped top-level channels.
    pub group_id: Option<SnowflakeId>,
    /// Display label shown in the dropdown and trigger.
    pub label: SharedString,
}

impl SelectItem for ParentGroupOption {
    type Value = Option<SnowflakeId>;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.group_id
    }

    fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty() || self.label.to_lowercase().contains(&q)
    }
}

/// Builds searchable parent group options (`Ungrouped` followed by all sorted groups).
pub fn build_parent_group_options(snap: &ServerSnapshot) -> SearchableVec<ParentGroupOption> {
    let mut items = vec![ParentGroupOption {
        group_id: None,
        label: t!("app.common.ungrouped").into(),
    }];
    items.extend(snap.sorted_groups().into_iter().map(|g| ParentGroupOption {
        group_id: Some(g.id),
        label: g.name.clone().into(),
    }));
    SearchableVec::new(items)
}
