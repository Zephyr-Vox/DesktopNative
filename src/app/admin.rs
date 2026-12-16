//! Administrative, RBAC, channel/group/ACL, moderation, metrics, and debug actions on [`AppStore`].

use crate::app::{ActiveOverlay, AppStore, PendingOp};
use client_core::model::{
    AccessEntry, AccessPrincipal, AppError, AsyncResource, Channel, ChannelGroup,
    CreateChannelInput, CreateGroupInput, CreateInviteInput, CreateMuteInput, Invite, Mute,
    MuteKind, Permission, PermissionConfigView, RoleBinding, ScopeRef, ServerMetrics,
    ServerSnapshot, SnowflakeId, UpdateChannelInput, UpdateGroupInput, UserDetail,
};
use client_core::runtime::{AdminCacheInvalidation, DebugRuntime};
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::{App, Context, Window};
use rust_i18n::t;
use std::collections::{BTreeMap, BTreeSet};

impl AppStore {
    // -----------------------------------------------------------------------
    // Conflict Recovery & Targeted Background Cache Revalidation
    // -----------------------------------------------------------------------

    /// Clears the 412 precondition conflict banner and refreshes snapshot and cached admin data.
    pub fn reload_after_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        self.precondition_conflict = false;
        self.admin_cache.clear();
        self.runtime.set_active_server(&server_id);
        if matches!(self.active_overlay, ActiveOverlay::ServerSettings(_))
            && !self
                .snapshot
                .as_ref()
                .is_some_and(|snap| ServerSnapshot::has_any_management_permission(snap))
        {
            self.active_overlay = ActiveOverlay::None;
        }
        cx.notify();
        window.refresh();
    }

    // Revalidates cached user list in the background without flashing back to a loading skeleton.
    pub(super) fn refresh_loaded_users(&mut self, cx: &mut Context<Self>) {
        if self.admin_cache.users.data().is_none() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime.list_users(server_id.clone()).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.users = match res {
                    Ok(list) => {
                        this.prefetch_user_details_avatars(&list, cx);
                        AsyncResource::Ready(list)
                    }
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    // Revalidates cached invites list in the background.
    fn refresh_loaded_invites(&mut self, cx: &mut Context<Self>) {
        if self.admin_cache.invites.data().is_none() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime.list_invites(server_id.clone()).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.invites = match res {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    // Revalidates cached RBAC bindings in the background.
    fn refresh_loaded_bindings(&mut self, cx: &mut Context<Self>) {
        if self.admin_cache.bindings.data().is_none() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime.list_bindings(server_id.clone()).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.bindings = match res {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    // Revalidates one group's cached ACL list in the background.
    fn refresh_loaded_group_access(&mut self, group_id: SnowflakeId, cx: &mut Context<Self>) {
        if self
            .admin_cache
            .group_access
            .get(&group_id)
            .and_then(AsyncResource::data)
            .is_none()
        {
            return;
        }
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime.list_group_access(server_id.clone(), group_id).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                match res {
                    Ok(entries) => {
                        this.admin_cache
                            .group_access
                            .insert(group_id, AsyncResource::Ready(entries));
                    }
                    Err(AppError::NotFound) => {
                        this.admin_cache.group_access.remove(&group_id);
                    }
                    Err(err) => {
                        this.admin_cache
                            .group_access
                            .insert(group_id, AsyncResource::Error(err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // Revalidates one channel's cached ACL list in the background.
    fn refresh_loaded_channel_access(&mut self, channel_id: SnowflakeId, cx: &mut Context<Self>) {
        if self
            .admin_cache
            .channel_access
            .get(&channel_id)
            .and_then(AsyncResource::data)
            .is_none()
        {
            return;
        }
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime
                .list_channel_access(server_id.clone(), channel_id)
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                match res {
                    Ok(entries) => {
                        this.admin_cache
                            .channel_access
                            .insert(channel_id, AsyncResource::Ready(entries));
                    }
                    Err(AppError::NotFound) => {
                        this.admin_cache.channel_access.remove(&channel_id);
                    }
                    Err(err) => {
                        this.admin_cache
                            .channel_access
                            .insert(channel_id, AsyncResource::Error(err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // Revalidates all currently cached mute scopes/filters in the background.
    fn refresh_loaded_mutes(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<(ScopeRef, Option<MuteKind>)> = self
            .admin_cache
            .mutes
            .iter()
            .filter_map(|(&key, res)| res.data().map(|_| key))
            .collect();
        for (scope, kind_filter) in keys {
            let server_id = self.active_server_id.clone();
            let generation = self.in_flight_gen;
            let runtime = self.runtime.clone();
            cx.spawn(async move |weak, cx| {
                let res = runtime
                    .list_mutes(server_id.clone(), scope, kind_filter)
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    if this.in_flight_gen != generation || this.active_server_id != server_id {
                        return;
                    }
                    let next = match res {
                        Ok(list) => AsyncResource::Ready(list),
                        Err(err) => AsyncResource::Error(err),
                    };
                    this.admin_cache.mutes.insert((scope, kind_filter), next);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    // Revalidates all currently cached permission config scopes in the background.
    fn refresh_loaded_permission_configs(&mut self, cx: &mut Context<Self>) {
        let scopes: Vec<ScopeRef> = self
            .admin_cache
            .perm_configs
            .iter()
            .filter_map(|(&scope, res)| res.data().map(|_| scope))
            .collect();
        for scope in scopes {
            let server_id = self.active_server_id.clone();
            let generation = self.in_flight_gen;
            let runtime = self.runtime.clone();
            cx.spawn(async move |weak, cx| {
                let res = runtime
                    .get_permission_config(server_id.clone(), scope)
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    if this.in_flight_gen != generation || this.active_server_id != server_id {
                        return;
                    }
                    let next = match res {
                        Ok(cfg) => AsyncResource::Ready(cfg),
                        Err(err) => AsyncResource::Error(err),
                    };
                    this.admin_cache.perm_configs.insert(scope, next);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    // Revalidates all loaded administrative caches after broad structural changes (such as role
    // mutations or debug persona changes).
    pub(super) fn refresh_all_loaded_admin_caches(&mut self, cx: &mut Context<Self>) {
        self.refresh_loaded_users(cx);
        self.refresh_loaded_invites(cx);
        self.refresh_loaded_bindings(cx);
        self.refresh_loaded_mutes(cx);
        self.refresh_loaded_permission_configs(cx);

        let group_ids: Vec<SnowflakeId> = self.admin_cache.group_access.keys().copied().collect();
        for gid in group_ids {
            self.refresh_loaded_group_access(gid, cx);
        }
        let channel_ids: Vec<SnowflakeId> =
            self.admin_cache.channel_access.keys().copied().collect();
        for cid in channel_ids {
            self.refresh_loaded_channel_access(cid, cx);
        }
    }

    // Revalidates only the specific cached administrative collections invalidated by a live server event.
    pub(super) fn apply_admin_invalidations(
        &mut self,
        targets: Vec<AdminCacheInvalidation>,
        cx: &mut Context<Self>,
    ) {
        if targets.contains(&AdminCacheInvalidation::All) {
            self.refresh_all_loaded_admin_caches(cx);
            return;
        }
        let mut refreshed_users = false;
        let mut refreshed_invites = false;
        let mut refreshed_bindings = false;
        let mut refreshed_mutes = false;
        let mut refreshed_all_perms = false;
        for target in targets {
            match target {
                AdminCacheInvalidation::Users if !refreshed_users => {
                    refreshed_users = true;
                    self.refresh_loaded_users(cx);
                }
                AdminCacheInvalidation::Invites if !refreshed_invites => {
                    refreshed_invites = true;
                    self.refresh_loaded_invites(cx);
                }
                AdminCacheInvalidation::Bindings if !refreshed_bindings => {
                    refreshed_bindings = true;
                    self.refresh_loaded_bindings(cx);
                }
                AdminCacheInvalidation::Mutes if !refreshed_mutes => {
                    refreshed_mutes = true;
                    self.refresh_loaded_mutes(cx);
                }
                AdminCacheInvalidation::PermissionConfig(None) if !refreshed_all_perms => {
                    refreshed_all_perms = true;
                    self.refresh_loaded_permission_configs(cx);
                }
                AdminCacheInvalidation::PermissionConfig(Some(scope)) if !refreshed_all_perms => {
                    self.refresh_loaded_permission_config_scope(scope, cx);
                }
                AdminCacheInvalidation::GroupAccess(gid) => {
                    self.refresh_loaded_group_access(gid, cx);
                }
                AdminCacheInvalidation::ChannelAccess(cid) => {
                    self.refresh_loaded_channel_access(cid, cx);
                }
                _ => {}
            }
        }
    }

    // Revalidates one specific scope's cached permission config in the background.
    fn refresh_loaded_permission_config_scope(&mut self, scope: ScopeRef, cx: &mut Context<Self>) {
        if self
            .admin_cache
            .perm_configs
            .get(&scope)
            .and_then(AsyncResource::data)
            .is_none()
        {
            return;
        }
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime
                .get_permission_config(server_id.clone(), scope)
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                let next = match res {
                    Ok(cfg) => AsyncResource::Ready(cfg),
                    Err(err) => AsyncResource::Error(err),
                };
                this.admin_cache.perm_configs.insert(scope, next);
                cx.notify();
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Explicit Manual Retry Helpers for Failed Admin Resources
    // -----------------------------------------------------------------------

    /// Retries loading the detailed member directory after a fetch error.
    pub fn retry_users(&mut self, cx: &mut Context<Self>) {
        self.admin_cache.users = AsyncResource::Idle;
        self.ensure_users(cx);
        cx.notify();
    }

    /// Retries loading active registration invites after a fetch error.
    pub fn retry_invites(&mut self, cx: &mut Context<Self>) {
        self.admin_cache.invites = AsyncResource::Idle;
        self.ensure_invites(cx);
        cx.notify();
    }

    /// Retries loading scoped RBAC role bindings after a fetch error.
    pub fn retry_bindings(&mut self, cx: &mut Context<Self>) {
        self.admin_cache.bindings = AsyncResource::Idle;
        self.ensure_bindings(cx);
        cx.notify();
    }

    /// Retries loading the permission configuration matrix for `scope` after a fetch error.
    pub fn retry_permission_config(&mut self, scope: ScopeRef, cx: &mut Context<Self>) {
        self.admin_cache.perm_configs.remove(&scope);
        self.ensure_permission_config(scope, cx);
        cx.notify();
    }

    /// Retries loading the moderation mute list for `(scope, kind_filter)` after a fetch error.
    pub fn retry_mutes(
        &mut self,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
        cx: &mut Context<Self>,
    ) {
        self.admin_cache.mutes.remove(&(scope, kind_filter));
        self.ensure_mutes(scope, kind_filter, cx);
        cx.notify();
    }

    /// Retries loading the ACL allowlist for `group_id` after a fetch error.
    pub fn retry_group_access(&mut self, group_id: SnowflakeId, cx: &mut Context<Self>) {
        self.admin_cache.group_access.remove(&group_id);
        self.ensure_group_access(group_id, cx);
        cx.notify();
    }

    /// Retries loading the ACL allowlist for `channel_id` after a fetch error.
    pub fn retry_channel_access(&mut self, channel_id: SnowflakeId, cx: &mut Context<Self>) {
        self.admin_cache.channel_access.remove(&channel_id);
        self.ensure_channel_access(channel_id, cx);
        cx.notify();
    }

    /// Retries loading server runtime metrics after a fetch error.
    pub fn retry_metrics(&mut self, cx: &mut Context<Self>) {
        self.admin_cache.metrics = AsyncResource::Idle;
        self.ensure_metrics(cx);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Channel Groups & Group ACLs
    // -----------------------------------------------------------------------

    /// Executes a group creation command, invoking `on_created` and closing the active dialog
    /// only after the runtime confirms creation.
    pub fn create_group(
        &mut self,
        input: CreateGroupInput,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_created: impl FnOnce(ChannelGroup, &mut Window, &mut App) + 'static,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::CreateGroup,
            window,
            cx,
            async move { runtime.create_group(server_id, input).await },
            move |_this, group, window, cx| {
                on_created(group, window, cx);
                window.close_dialog(cx);
            },
        );
    }

    /// Executes a group update command (`If-Match` ETag scoped).
    pub fn update_group(
        &mut self,
        input: UpdateGroupInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let op = PendingOp::GroupMutate(input.group_id);
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move { runtime.update_group(server_id, input).await },
            |_this, _group, _window, _cx| {},
        );
    }

    /// Executes a group delete command (`If-Match` ETag scoped), optionally closing the active dialog.
    pub fn delete_group(
        &mut self,
        group_id: SnowflakeId,
        if_match: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::GroupMutate(group_id),
            window,
            cx,
            async move { runtime.delete_group(server_id, group_id, if_match).await },
            move |this, _unit, window, cx| {
                this.admin_cache.group_access.remove(&group_id);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Returns the cached ACL allowlist resource for `group_id`.
    pub fn group_access_resource(
        &self,
        group_id: SnowflakeId,
    ) -> Option<&AsyncResource<Vec<AccessEntry>>> {
        self.admin_cache.group_access.get(&group_id)
    }

    /// Ensures the ACL allowlist for `group_id` has been loaded or queued for loading without
    /// synchronously notifying during `render()`.
    pub fn ensure_group_access(&mut self, group_id: SnowflakeId, cx: &mut Context<Self>) {
        if !self
            .admin_cache
            .group_access
            .get(&group_id)
            .is_none_or(AsyncResource::needs_fetch)
        {
            return;
        }
        self.admin_cache
            .group_access
            .insert(group_id, AsyncResource::Loading);
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime.list_group_access(server_id.clone(), group_id).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                let next = match res {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                this.admin_cache.group_access.insert(group_id, next);
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds a principal to a group ACL (`If-Match` ETag scoped).
    pub fn add_group_access(
        &mut self,
        group_id: SnowflakeId,
        if_match: &str,
        principal: AccessPrincipal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::GroupAclMutate(group_id),
            window,
            cx,
            async move {
                runtime
                    .add_group_access(server_id, group_id, if_match, principal)
                    .await
            },
            move |this, _entry, _window, cx| {
                this.refresh_loaded_group_access(group_id, cx);
            },
        );
    }

    /// Removes an ACL entry from a group (`If-Match` ETag scoped).
    pub fn delete_group_access(
        &mut self,
        group_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::GroupAclMutate(group_id),
            window,
            cx,
            async move {
                runtime
                    .delete_group_access(server_id, group_id, access_id, if_match)
                    .await
            },
            move |this, _unit, _window, cx| {
                this.refresh_loaded_group_access(group_id, cx);
            },
        );
    }

    // -----------------------------------------------------------------------
    // Channels & Channel ACLs
    // -----------------------------------------------------------------------

    /// Executes a channel creation command, invoking `on_created` and closing the active dialog
    /// only after the runtime confirms creation.
    pub fn create_channel(
        &mut self,
        input: CreateChannelInput,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_created: impl FnOnce(Channel, &mut Window, &mut App) + 'static,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::CreateChannel,
            window,
            cx,
            async move { runtime.create_channel(server_id, input).await },
            move |_this, channel, window, cx| {
                on_created(channel, window, cx);
                window.close_dialog(cx);
            },
        );
    }

    /// Executes a channel update command (`If-Match` ETag scoped).
    pub fn update_channel(
        &mut self,
        input: UpdateChannelInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let op = PendingOp::ChannelMutate(input.channel_id);
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move { runtime.update_channel(server_id, input).await },
            |_this, _ch, _window, _cx| {},
        );
    }

    /// Executes a channel delete command (`If-Match` ETag scoped), optionally closing the active dialog.
    pub fn delete_channel(
        &mut self,
        channel_id: SnowflakeId,
        if_match: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::ChannelMutate(channel_id),
            window,
            cx,
            async move {
                runtime
                    .delete_channel(server_id, channel_id, if_match)
                    .await
            },
            move |this, _unit, window, cx| {
                this.admin_cache.channel_access.remove(&channel_id);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Returns the cached ACL allowlist resource for `channel_id`.
    pub fn channel_access_resource(
        &self,
        channel_id: SnowflakeId,
    ) -> Option<&AsyncResource<Vec<AccessEntry>>> {
        self.admin_cache.channel_access.get(&channel_id)
    }

    /// Ensures the ACL allowlist for `channel_id` has been loaded or queued for loading without
    /// synchronously notifying during `render()`.
    pub fn ensure_channel_access(&mut self, channel_id: SnowflakeId, cx: &mut Context<Self>) {
        if !self
            .admin_cache
            .channel_access
            .get(&channel_id)
            .is_none_or(AsyncResource::needs_fetch)
        {
            return;
        }
        self.admin_cache
            .channel_access
            .insert(channel_id, AsyncResource::Loading);
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime
                .list_channel_access(server_id.clone(), channel_id)
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                let next = match res {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                this.admin_cache.channel_access.insert(channel_id, next);
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds a principal to a channel ACL with optional parent grant (`If-Match` ETag scoped).
    pub fn add_channel_access(
        &mut self,
        channel_id: SnowflakeId,
        if_match: &str,
        principal: AccessPrincipal,
        grant_parent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let parent_group_id = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.channel_by_id(channel_id))
            .and_then(|ch| ch.group_id);
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::ChannelAclMutate(channel_id),
            window,
            cx,
            async move {
                runtime
                    .add_channel_access(server_id, channel_id, if_match, principal, grant_parent)
                    .await
            },
            move |this, _entry, _window, cx| {
                this.refresh_loaded_channel_access(channel_id, cx);
                if grant_parent && let Some(gid) = parent_group_id {
                    this.refresh_loaded_group_access(gid, cx);
                }
            },
        );
    }

    /// Removes an ACL entry from a channel (`If-Match` ETag scoped).
    pub fn delete_channel_access(
        &mut self,
        channel_id: SnowflakeId,
        access_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::ChannelAclMutate(channel_id),
            window,
            cx,
            async move {
                runtime
                    .delete_channel_access(server_id, channel_id, access_id, if_match)
                    .await
            },
            move |this, _unit, _window, cx| {
                this.refresh_loaded_channel_access(channel_id, cx);
            },
        );
    }

    // -----------------------------------------------------------------------
    // Members & Invites
    // -----------------------------------------------------------------------

    /// Returns the cached detailed member directory resource.
    pub fn users_resource(&self) -> &AsyncResource<Vec<UserDetail>> {
        &self.admin_cache.users
    }

    /// Ensures the server member directory (`GET /users`) has been loaded or queued for loading
    /// without synchronously notifying during `render()`.
    pub fn ensure_users(&mut self, cx: &mut Context<Self>) {
        if !self.admin_cache.users.needs_fetch() {
            return;
        }
        self.admin_cache.users = AsyncResource::Loading;
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime.list_users(server_id.clone()).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.users = match res {
                    Ok(list) => {
                        this.prefetch_user_details_avatars(&list, cx);
                        AsyncResource::Ready(list)
                    }
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Renames a user via admin action, optionally closing the active modal dialog on success.
    pub fn admin_update_nickname(
        &mut self,
        user_id: SnowflakeId,
        nickname: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let nickname = nickname.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            async move {
                runtime
                    .admin_update_nickname(server_id, user_id, nickname)
                    .await
            },
            move |this, _unit, window, cx| {
                this.refresh_loaded_users(cx);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Resets a user's password via admin action, optionally closing the active modal dialog.
    pub fn admin_reset_password(
        &mut self,
        user_id: SnowflakeId,
        new_password: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let new_password = new_password.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            async move {
                runtime
                    .admin_reset_password(server_id, user_id, new_password)
                    .await
            },
            move |this, _unit, window, cx| {
                this.refresh_loaded_users(cx);
                window.push_notification(
                    Notification::success(t!("app.server_settings.members.reset_password_done")),
                    cx,
                );
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Kicks a member out of a voice channel, optionally closing the active confirmation dialog.
    pub fn kick_channel_member(
        &mut self,
        channel_id: SnowflakeId,
        user_id: SnowflakeId,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            async move {
                runtime
                    .kick_channel_member(server_id, channel_id, user_id)
                    .await
            },
            move |_this, _unit, window, cx| {
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Bans or unbans a user via admin action, optionally closing the active dialog on success.
    pub fn admin_set_banned(
        &mut self,
        user_id: SnowflakeId,
        ban: bool,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            async move {
                if ban {
                    runtime.admin_ban_user(server_id, user_id).await
                } else {
                    runtime.admin_unban_user(server_id, user_id).await
                }
            },
            move |this, _unit, window, cx| {
                this.refresh_loaded_users(cx);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Hard-deletes a user via admin action, optionally closing the active dialog on success.
    pub fn admin_delete_user(
        &mut self,
        user_id: SnowflakeId,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::MemberAction(user_id),
            window,
            cx,
            async move { runtime.admin_delete_user(server_id, user_id).await },
            move |this, _unit, window, cx| {
                this.refresh_loaded_users(cx);
                this.refresh_loaded_bindings(cx);
                this.refresh_loaded_mutes(cx);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Returns the cached registration invites resource.
    pub fn invites_resource(&self) -> &AsyncResource<Vec<Invite>> {
        &self.admin_cache.invites
    }

    /// Ensures registration invites (`GET /admin/invites`) have been loaded or queued for loading
    /// without synchronously notifying during `render()`.
    pub fn ensure_invites(&mut self, cx: &mut Context<Self>) {
        if !self.admin_cache.invites.needs_fetch() {
            return;
        }
        self.admin_cache.invites = AsyncResource::Loading;
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime.list_invites(server_id.clone()).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.invites = match res {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Creates a new invite and stores its one-time plaintext reveal payload.
    pub fn create_invite(
        &mut self,
        input: CreateInviteInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::CreateInvite,
            window,
            cx,
            async move { runtime.create_invite(server_id, input).await },
            |this, created, _window, cx| {
                this.created_invite_reveal = Some(created);
                this.refresh_loaded_invites(cx);
            },
        );
    }

    /// Revokes an invite.
    pub fn delete_invite(
        &mut self,
        invite_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::DeleteInvite(invite_id),
            window,
            cx,
            async move { runtime.delete_invite(server_id, invite_id).await },
            |this, _unit, _window, cx| {
                this.refresh_loaded_invites(cx);
            },
        );
    }

    // -----------------------------------------------------------------------
    // RBAC Roles, Bindings, Permission Matrix & Ownership Transfer
    // -----------------------------------------------------------------------

    /// Creates a custom RBAC role, optionally closing the active modal dialog on success.
    pub fn create_role(
        &mut self,
        key: &str,
        display_name: &str,
        rank: i64,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let key = key.to_string();
        let display_name = display_name.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::CreateRole,
            window,
            cx,
            async move {
                runtime
                    .create_role(server_id, key, display_name, rank)
                    .await
            },
            move |this, _role, window, cx| {
                this.refresh_loaded_permission_configs(cx);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Updates an RBAC role (`If-Match` ETag protected), optionally closing the active modal dialog.
    #[allow(clippy::too_many_arguments)]
    pub fn update_role(
        &mut self,
        key: &str,
        if_match: &str,
        display_name: &str,
        rank: Option<i64>,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let key = key.to_string();
        let if_match = if_match.to_string();
        let display_name = display_name.to_string();
        let op = PendingOp::RoleUpdate(key.clone());
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move {
                runtime
                    .update_role(server_id, key, if_match, display_name, rank)
                    .await
            },
            move |_this, _role, window, cx| {
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Deletes a custom RBAC role (`If-Match` ETag protected), optionally closing the confirmation dialog.
    pub fn delete_role(
        &mut self,
        key: &str,
        if_match: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let key = key.to_string();
        let if_match = if_match.to_string();
        let op = PendingOp::RoleDelete(key.clone());
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move { runtime.delete_role(server_id, key, if_match).await },
            move |this, _unit, window, cx| {
                this.refresh_loaded_permission_configs(cx);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Returns the cached RBAC role bindings resource.
    pub fn bindings_resource(&self) -> &AsyncResource<Vec<RoleBinding>> {
        &self.admin_cache.bindings
    }

    /// Ensures RBAC role bindings (`GET /rbac/bindings`) have been loaded or queued for loading
    /// without synchronously notifying during `render()`.
    pub fn ensure_bindings(&mut self, cx: &mut Context<Self>) {
        if !self.admin_cache.bindings.needs_fetch() {
            return;
        }
        self.admin_cache.bindings = AsyncResource::Loading;
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime.list_bindings(server_id.clone()).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.bindings = match res {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Assigns an RBAC role binding, optionally closing the active modal dialog on success.
    pub fn create_binding(
        &mut self,
        user_id: SnowflakeId,
        role_key: &str,
        scope: ScopeRef,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let role_key = role_key.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::CreateBinding,
            window,
            cx,
            async move {
                runtime
                    .create_binding(server_id, user_id, role_key, scope)
                    .await
            },
            move |this, _binding, window, cx| {
                this.refresh_loaded_bindings(cx);
                this.refresh_loaded_users(cx);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Deletes an RBAC role binding.
    pub fn delete_binding(
        &mut self,
        binding_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::DeleteBinding(binding_id),
            window,
            cx,
            async move { runtime.delete_binding(server_id, binding_id).await },
            |this, _unit, _window, cx| {
                this.refresh_loaded_bindings(cx);
                this.refresh_loaded_users(cx);
            },
        );
    }

    /// Returns the cached permission configuration matrix resource for `scope`.
    pub fn permission_config_resource(
        &self,
        scope: ScopeRef,
    ) -> Option<&AsyncResource<PermissionConfigView>> {
        self.admin_cache.perm_configs.get(&scope)
    }

    /// Ensures the permission configuration matrix for `scope` has been loaded or queued without
    /// synchronously notifying during `render()`.
    pub fn ensure_permission_config(&mut self, scope: ScopeRef, cx: &mut Context<Self>) {
        if !self
            .admin_cache
            .perm_configs
            .get(&scope)
            .is_none_or(AsyncResource::needs_fetch)
        {
            return;
        }
        self.admin_cache
            .perm_configs
            .insert(scope, AsyncResource::Loading);
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime
                .get_permission_config(server_id.clone(), scope)
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                let next = match res {
                    Ok(cfg) => AsyncResource::Ready(cfg),
                    Err(err) => AsyncResource::Error(err),
                };
                this.admin_cache.perm_configs.insert(scope, next);
                cx.notify();
            });
        })
        .detach();
    }

    /// Replaces the local permission configuration snapshot for `scope` (`If-Match` scoped).
    pub fn update_permission_config(
        &mut self,
        scope: ScopeRef,
        if_match: &str,
        config: BTreeMap<String, BTreeSet<Permission>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::PermissionConfigMutate(scope),
            window,
            cx,
            async move {
                runtime
                    .update_permission_config(server_id, scope, if_match, config)
                    .await
            },
            move |this, view, _window, cx| {
                this.admin_cache
                    .perm_configs
                    .insert(scope, AsyncResource::Ready(view));
                this.refresh_loaded_permission_configs(cx);
            },
        );
    }

    /// Resets the permission configuration for `scope` to inheritance or server defaults.
    pub fn reset_permission_config(
        &mut self,
        scope: ScopeRef,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::PermissionConfigMutate(scope),
            window,
            cx,
            async move {
                runtime
                    .reset_permission_config(server_id, scope, if_match)
                    .await
            },
            move |this, view, _window, cx| {
                this.admin_cache
                    .perm_configs
                    .insert(scope, AsyncResource::Ready(view));
                this.refresh_loaded_permission_configs(cx);
            },
        );
    }

    /// Transfers server ownership to `target_user_id`, optionally closing the active dialog on success.
    pub fn transfer_ownership(
        &mut self,
        target_user_id: SnowflakeId,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::TransferOwnership,
            window,
            cx,
            async move { runtime.transfer_ownership(server_id, target_user_id).await },
            move |this, _unit, window, cx| {
                this.active_overlay = ActiveOverlay::None;
                this.admin_cache.clear();
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    // -----------------------------------------------------------------------
    // Moderation Mutes & Metrics
    // -----------------------------------------------------------------------

    /// Returns the cached moderation mute list resource for `(scope, kind_filter)`.
    pub fn mutes_resource(
        &self,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
    ) -> Option<&AsyncResource<Vec<Mute>>> {
        self.admin_cache.mutes.get(&(scope, kind_filter))
    }

    /// Ensures moderation mutes at `(scope, kind_filter)` have been loaded or queued without
    /// synchronously notifying during `render()`.
    pub fn ensure_mutes(
        &mut self,
        scope: ScopeRef,
        kind_filter: Option<MuteKind>,
        cx: &mut Context<Self>,
    ) {
        let key = (scope, kind_filter);
        if !self
            .admin_cache
            .mutes
            .get(&key)
            .is_none_or(AsyncResource::needs_fetch)
        {
            return;
        }
        self.admin_cache.mutes.insert(key, AsyncResource::Loading);
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime
                .list_mutes(server_id.clone(), scope, kind_filter)
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                let next = match res {
                    Ok(list) => AsyncResource::Ready(list),
                    Err(err) => AsyncResource::Error(err),
                };
                this.admin_cache.mutes.insert(key, next);
                cx.notify();
            });
        })
        .detach();
    }

    /// Creates a moderation mute, optionally closing the active modal dialog on success.
    pub fn create_mute(
        &mut self,
        input: CreateMuteInput,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::CreateMute,
            window,
            cx,
            async move { runtime.create_mute(server_id, input).await },
            move |this, _mute, window, cx| {
                this.refresh_loaded_mutes(cx);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Updates a moderation mute's expiration or reason (`If-Match` ETag scoped), optionally closing the active modal dialog.
    #[allow(clippy::too_many_arguments)]
    pub fn update_mute(
        &mut self,
        mute_id: SnowflakeId,
        if_match: &str,
        duration_minutes: Option<u64>,
        reason: &str,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let reason = reason.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::MuteMutate(mute_id),
            window,
            cx,
            async move {
                runtime
                    .update_mute(server_id, mute_id, if_match, duration_minutes, reason)
                    .await
            },
            move |this, _mute, window, cx| {
                this.refresh_loaded_mutes(cx);
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Deletes a moderation mute (`If-Match` ETag scoped).
    pub fn delete_mute(
        &mut self,
        mute_id: SnowflakeId,
        if_match: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let if_match = if_match.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::MuteMutate(mute_id),
            window,
            cx,
            async move { runtime.delete_mute(server_id, mute_id, if_match).await },
            |this, _unit, _window, cx| {
                this.refresh_loaded_mutes(cx);
            },
        );
    }

    /// Returns the cached server runtime metrics resource (`GET /admin/metrics`).
    pub fn metrics_resource(&self) -> &AsyncResource<ServerMetrics> {
        &self.admin_cache.metrics
    }

    /// Ensures server runtime metrics have been loaded or queued for initial fetch without
    /// synchronously notifying during `render()`.
    pub fn ensure_metrics(&mut self, cx: &mut Context<Self>) {
        if !self.admin_cache.metrics.needs_fetch() {
            return;
        }
        self.admin_cache.metrics = AsyncResource::Loading;
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let res = runtime.get_metrics(server_id.clone()).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.metrics = match res {
                    Ok(metrics) => AsyncResource::Ready(metrics),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Explicitly refreshes server runtime metrics while keeping existing cached cards visible
    /// (`AsyncResource::Refreshing`) and spinning the Refresh button.
    pub fn refresh_metrics(&mut self, cx: &mut Context<Self>) {
        if self.admin_cache.metrics.is_busy() {
            return;
        }
        self.admin_cache.metrics = match self.admin_cache.metrics.data().cloned() {
            Some(existing) => AsyncResource::Refreshing(existing),
            None => AsyncResource::Loading,
        };
        let server_id = self.active_server_id.clone();
        let generation = self.in_flight_gen;
        let runtime = self.runtime.clone();
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let res = runtime.get_metrics(server_id.clone()).await;
            let _ = weak.update(cx, |this, cx| {
                if this.in_flight_gen != generation || this.active_server_id != server_id {
                    return;
                }
                this.admin_cache.metrics = match res {
                    Ok(metrics) => AsyncResource::Ready(metrics),
                    Err(err) => AsyncResource::Error(err),
                };
                cx.notify();
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Optional Mock/Debug Simulation Actions (`DebugRuntime`)
    // -----------------------------------------------------------------------

    /// Executes a debug simulation control action on the runtime when supported.
    pub fn run_debug(
        &mut self,
        action: impl FnOnce(&dyn DebugRuntime, &str),
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        if let Some(debug) = self.runtime.debug() {
            action(debug, &server_id);
        }
        cx.notify();
    }

    /// Resets all mock fixtures and clears cached administrative views and preview overrides.
    pub fn reset_debug_fixtures(&mut self, cx: &mut Context<Self>) {
        self.preview_workspace_skeleton = false;
        self.preview_voice_validating = false;
        self.voice_cues.reset();
        self.reset_async_state();
        if let Some(debug) = self.runtime.debug() {
            debug.reset_all();
        }
        cx.notify();
    }

    /// Triggers a live private channel hot-revocation and shows a warning notice.
    pub fn debug_hot_revoke_private_channel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        if let Some(debug) = self.runtime.debug() {
            debug.hot_revoke_private_channel(&server_id);
            window.push_notification(
                Notification::warning(t!("app.banner.visibility_revoked")),
                cx,
            );
            cx.notify();
        }
    }
}
