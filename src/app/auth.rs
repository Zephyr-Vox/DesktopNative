//! Server profile lifecycle, onboarding/auth, presence, and self-account actions on [`AppStore`].

use crate::app::{ActiveOverlay, AppStore, PendingOp};
use crate::ui::components::{
    AvatarCropperOptions, load_crop_image_from_path, open_avatar_cropper_dialog,
};
use client_core::model::{
    ActivityPrivacy, AppError, AvatarUploadInput, DEFAULT_ZEPHYRPASS_ISSUER, PresenceStatus,
    ServerCard,
};
use client_core::runtime::LocalAudioCommand;
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::{Context, PathPromptOptions, Window};
use rust_i18n::t;
use std::sync::Arc;

impl AppStore {
    /// Opens a validated `http://` or `https://` URL in the OS default browser.
    pub fn open_external_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let is_zp_portal = !self.zephyrpass_sessions.is_empty()
            && (url_matches_issuer(url, DEFAULT_ZEPHYRPASS_ISSUER)
                || self
                    .zephyrpass_sessions
                    .iter()
                    .any(|s| url_matches_issuer(url, &s.issuer)));
        let runtime = Arc::clone(&self.runtime);
        let url = url.to_owned();
        cx.spawn_in(window, async move |weak, cx| {
            match runtime.open_external_url(url).await {
                Ok(()) => {
                    if is_zp_portal {
                        let _ = weak.update(cx, |this, _| {
                            if !this.zephyrpass_sessions.is_empty() {
                                this.zephyrpass_manage_opened = true;
                            }
                        });
                    }
                }
                Err(err) => {
                    let _ = weak.update_in(cx, |this, window, cx| {
                        this.handle_error(err, window, cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Launches an interactive browser OAuth 2.0 + PKCE login flow for `issuer`.
    pub fn start_zephyrpass_login(
        &mut self,
        issuer: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_zephyrpass_login_internal(issuer, false, false, window, cx);
    }

    /// Launches progressive browser OAuth 2.0 consent requesting the `sync` scope, optionally
    /// enabling cloud sync and running an immediate initial sync upon approval.
    pub fn authorize_zephyrpass_sync(
        &mut self,
        enable_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let issuer = self
            .primary_zephyrpass_session()
            .map(|s| s.issuer.clone())
            .unwrap_or_else(|| DEFAULT_ZEPHYRPASS_ISSUER.to_owned());
        self.start_zephyrpass_login_internal(issuer, true, enable_after, window, cx);
    }

    fn start_zephyrpass_login_internal(
        &mut self,
        issuer: String,
        include_sync_scope: bool,
        enable_sync_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let normalized = issuer.trim().trim_end_matches('/').to_owned();
        if normalized.is_empty() {
            self.handle_error(AppError::InvalidInput, window, cx);
            return;
        }
        let op = PendingOp::ZephyrPassLogin(normalized.clone());
        if !self.in_flight.insert(op.clone()) {
            return;
        }
        cx.notify();

        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = runtime
                .start_zephyrpass_login(normalized, None, include_sync_scope)
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.in_flight.remove(&op);
                match result {
                    Ok(session) => {
                        if include_sync_scope {
                            if session.has_sync_scope {
                                if enable_sync_after {
                                    this.cloud_sync.enabled = true;
                                    this.persist_settings();
                                }
                                if this.cloud_sync.enabled {
                                    this.sync_cloud_now(false, window, cx);
                                }
                            } else {
                                this.handle_error(
                                    AppError::ZephyrPassSyncInsufficientScope,
                                    window,
                                    cx,
                                );
                            }
                        } else {
                            window.push_notification(
                                Notification::success(
                                    t!(
                                        "app.onboarding.zephyrpass_signed_in_toast",
                                        username = session.profile.username
                                    )
                                    .to_string(),
                                ),
                                cx,
                            );
                        }
                    }
                    Err(AppError::ZephyrPassCancelled) => {}
                    Err(err) => this.handle_error(err, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Toggles ZephyrPass cloud synchronization on this device, triggering progressive `sync`
    /// scope consent in the browser when needed.
    pub fn set_cloud_sync_enabled(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !enabled {
            if self.cloud_sync.enabled {
                self.cloud_sync.enabled = false;
                self.persist_settings();
                cx.notify();
            }
            return;
        }
        let has_sync = self
            .primary_zephyrpass_session()
            .is_some_and(|s| s.has_sync_scope);
        if !has_sync {
            self.authorize_zephyrpass_sync(true, window, cx);
            return;
        }
        self.cloud_sync.enabled = true;
        self.persist_settings();
        self.sync_cloud_now(false, window, cx);
        cx.notify();
    }

    /// Toggles synchronization of portable desktop settings (`desktop.settings`).
    pub fn set_cloud_sync_settings(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cloud_sync.sync_settings == enabled {
            return;
        }
        self.cloud_sync.sync_settings = enabled;
        self.persist_settings();
        if self.cloud_sync.enabled && enabled {
            self.sync_cloud_now(false, window, cx);
        }
        cx.notify();
    }

    /// Toggles synchronization of the saved community server list (`desktop.servers`).
    pub fn set_cloud_sync_servers(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cloud_sync.sync_servers == enabled {
            return;
        }
        self.cloud_sync.sync_servers = enabled;
        self.persist_settings();
        if self.cloud_sync.enabled && enabled {
            self.sync_cloud_now(false, window, cx);
        }
        cx.notify();
    }

    /// Triggers an immediate ZephyrPass cloud-sync round-trip across enabled buckets.
    pub fn sync_cloud_now(
        &mut self,
        show_success_toast: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = PendingOp::CloudSyncNow;
        if !self.in_flight.insert(op.clone()) {
            return;
        }
        cx.notify();

        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = runtime.sync_cloud_now().await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.in_flight.remove(&op);
                match result {
                    Ok(status) => {
                        this.cloud_sync_status = status;
                        if show_success_toast {
                            window.push_notification(
                                Notification::success(t!(
                                    "app.personal_settings.zp_sync_done_toast"
                                )),
                                cx,
                            );
                        }
                    }
                    Err(err) => this.handle_error(err, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Clears all remote ZephyrPass cloud-sync buckets for the active account while keeping local
    /// settings and servers untouched.
    pub fn clear_cloud_sync_data(
        &mut self,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = PendingOp::ClearCloudSyncData;
        if !self.in_flight.insert(op.clone()) {
            return;
        }
        cx.notify();

        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = runtime.clear_cloud_sync_data().await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.in_flight.remove(&op);
                match result {
                    Ok(()) => {
                        this.cloud_sync.enabled = false;
                        this.persist_settings();
                        window.push_notification(
                            Notification::success(t!(
                                "app.personal_settings.zp_clear_cloud_done_toast"
                            )),
                            cx,
                        );
                        if close_dialog {
                            window.close_dialog(cx);
                        }
                    }
                    Err(err) => this.handle_error(err, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Cancels an in-flight interactive browser login flow for `issuer`.
    pub fn cancel_zephyrpass_login(&mut self, issuer: &str, cx: &mut Context<Self>) {
        let normalized = issuer.trim().trim_end_matches('/').to_owned();
        self.runtime.cancel_zephyrpass_login(normalized.clone());
        self.in_flight
            .remove(&PendingOp::ZephyrPassLogin(normalized));
        cx.notify();
    }

    /// Revokes and removes the local desktop ZephyrPass session for `issuer`.
    pub fn logout_zephyrpass(
        &mut self,
        issuer: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let normalized = issuer.trim().trim_end_matches('/').to_owned();
        let op = PendingOp::ZephyrPassLogout(normalized.clone());
        if !self.in_flight.insert(op.clone()) {
            return;
        }
        cx.notify();

        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = runtime.logout_zephyrpass(normalized).await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.in_flight.remove(&op);
                match result {
                    Ok(()) => {
                        window.push_notification(
                            Notification::success(t!("app.onboarding.zephyrpass_signed_out_toast")),
                            cx,
                        );
                    }
                    Err(err) => this.handle_error(err, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Activates the first owner on an uninitialized server using the signed-in ZephyrPass session.
    pub fn activate_owner_with_zephyrpass(
        &mut self,
        code: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let code = code.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::ActivateOwner,
            window,
            cx,
            async move {
                runtime
                    .activate_owner_with_zephyrpass(server_id, code)
                    .await
            },
            |this, _unit, _window, _cx| {
                this.admin_cache.clear();
            },
        );
    }

    /// Signs into the active server using the signed-in ZephyrPass session (with optional invite).
    pub fn login_with_zephyrpass(
        &mut self,
        invite: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = PendingOp::AuthSubmit;
        if !self.in_flight.insert(op.clone()) {
            return;
        }
        let generation = self.in_flight_gen;
        cx.notify();

        let server_id = self.active_server_id.clone();
        let server_id_done = server_id.clone();
        let invite = invite.map(str::to_string);
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = runtime.login_with_zephyrpass(server_id, invite).await;
            let _ = weak.update_in(cx, |this, window, cx| {
                let active = this.in_flight.remove(&op);
                if !active || this.in_flight_gen != generation {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(()) => {
                        this.zephyrpass_invite_needed_server = None;
                        this.admin_cache.clear();
                        this.selected_channel_id = this
                            .snapshot
                            .as_ref()
                            .and_then(|snap| snap.local_voice_channel_id());
                    }
                    Err(AppError::InviteRequired) => {
                        this.zephyrpass_invite_needed_server = Some(server_id_done);
                        this.handle_error(AppError::InviteRequired, window, cx);
                    }
                    Err(err) => this.handle_error(err, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Syncs the signed-in ZephyrPass user's profile (`nickname`, `avatar`) on the active server.
    pub fn sync_self_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::SyncSelfProfile,
            window,
            cx,
            async move { runtime.sync_self_profile(server_id).await },
            |this, _unit, window, cx| {
                this.prefetch_snapshot_avatars(cx);
                this.refresh_loaded_users(cx);
                window.push_notification(
                    Notification::success(t!("app.account_settings.profile_synced")),
                    cx,
                );
            },
        );
    }

    /// Updates the active server's custom display name (`If-Match` protected, `server.manage`).
    pub fn update_server_profile(
        &mut self,
        if_match: String,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let name = name.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::UpdateServerProfile,
            window,
            cx,
            async move {
                runtime
                    .update_server_profile(server_id, if_match, name)
                    .await
            },
            |_this, _unit, window, cx| {
                window.push_notification(
                    Notification::success(t!("app.server_settings.overview.server_name_updated")),
                    cx,
                );
            },
        );
    }

    /// Opens the OS file picker and launches the image cropper dialog to upload a custom server icon.
    pub fn pick_and_upload_server_icon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_pending(&PendingOp::UploadServerIcon)
            || self.is_pending(&PendingOp::DeleteServerIcon)
        {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("app.server_settings.overview.upload_icon").into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => {
                    let _ = weak.update_in(cx, |this, window, cx| {
                        this.handle_error(AppError::Internal(err.to_string()), window, cx);
                    });
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let load_result = cx
                .background_executor()
                .spawn(async move { load_crop_image_from_path(&path) })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| match load_result {
                Ok(loaded) => {
                    let store = cx.entity();
                    open_avatar_cropper_dialog(
                        loaded,
                        AvatarCropperOptions::server_icon(),
                        move |cropped, window, cx| {
                            store.update(cx, |s, cx| {
                                s.set_server_icon(Some(cropped), window, cx);
                            });
                        },
                        window,
                        cx,
                    );
                }
                Err(err) => this.handle_error(err, window, cx),
            });
        })
        .detach();
    }

    /// Uploads or removes the active server's custom icon (`server.manage`).
    pub fn set_server_icon(
        &mut self,
        icon: Option<AvatarUploadInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_pending(&PendingOp::UploadServerIcon)
            || self.is_pending(&PendingOp::DeleteServerIcon)
        {
            return;
        }
        let op = if icon.is_some() {
            PendingOp::UploadServerIcon
        } else {
            PendingOp::DeleteServerIcon
        };
        let server_id = self.active_server_id.clone();
        let server_id_done = server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move { runtime.set_server_icon(server_id, icon).await },
            move |this, uploaded_icon, window, cx| {
                this.server_icon_upload_progress = None;
                if let Some(media_ref) = uploaded_icon {
                    this.prefetch_avatar(&server_id_done, &media_ref, cx);
                    window.push_notification(
                        Notification::success(t!(
                            "app.server_settings.overview.server_icon_updated"
                        )),
                        cx,
                    );
                } else {
                    window.push_notification(
                        Notification::success(t!(
                            "app.server_settings.overview.server_icon_removed"
                        )),
                        cx,
                    );
                }
            },
        );
    }

    /// Adds a new community server from a parsed [`ServerCard`] and focuses it.
    pub fn add_server(&mut self, card: ServerCard, window: &mut Window, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::AddServer,
            window,
            cx,
            async move { runtime.add_server(card).await },
            |this, profile, _window, cx| {
                this.focus_server(profile.id, cx);
            },
        );
    }

    /// Updates a saved server's [`ServerCard`] connection parameters, optionally closing the active dialog.
    pub fn update_server_card(
        &mut self,
        server_id: String,
        card: ServerCard,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = PendingOp::UpdateServer(server_id.clone());
        let runtime = self.runtime.clone();
        let target_id = server_id.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move { runtime.update_server_card(server_id, card).await },
            move |this, _profile, window, cx| {
                this.voice_cues.clear_server(&target_id);
                if this.active_server_id == target_id {
                    this.active_overlay = ActiveOverlay::None;
                    this.selected_channel_id = None;
                    this.local_voice_validating = false;
                    this.pending_join_cue_channel = None;
                    this.local_audio.local_desktop_audio_sharing = false;
                    this.local_audio.desktop_source = None;
                    this.runtime
                        .send_audio_command(LocalAudioCommand::StopDesktopAudio);
                    this.admin_cache.clear();
                }
                window.push_notification(
                    Notification::success(t!("app.server_menu.server_updated")),
                    cx,
                );
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Removes a saved community server profile and falls back to the next remaining server
    /// (or empty onboarding when the last saved server is removed).
    pub fn remove_server(
        &mut self,
        server_id: String,
        close_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = PendingOp::RemoveServer(server_id.clone());
        let runtime = self.runtime.clone();
        let target_id = server_id.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move { runtime.remove_server(server_id).await },
            move |this, _unit, window, cx| {
                let removed_active = this.active_server_id == target_id;
                this.server_menu = None;
                this.voice_cues.clear_server(&target_id);
                this.server_activity_privacy.remove(&target_id);
                this.user_audio.remove(&target_id);
                this.recording.remove_server(&target_id);
                this.avatars.remove_server(&target_id);
                if removed_active {
                    let remaining = this.runtime.initial_servers();
                    this.servers = remaining;
                    let next_id = this
                        .servers
                        .first()
                        .map(|srv| srv.id.clone())
                        .unwrap_or_default();
                    this.local_audio.local_desktop_audio_sharing = false;
                    this.local_audio.desktop_source = None;
                    this.runtime
                        .send_audio_command(LocalAudioCommand::StopDesktopAudio);
                    this.focus_server(next_id, cx);
                } else {
                    this.persist_settings();
                }
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
        );
    }

    /// Re-probes and attempts to reconnect the currently focused offline server.
    pub fn reconnect_active_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_server_id.is_empty() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let op = PendingOp::ReconnectServer(server_id.clone());
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move { runtime.reconnect(server_id).await },
            |_this, _unit, _window, _cx| {},
        );
    }

    /// Accepts the presented SPKI fingerprint on a mismatched server.
    pub fn accept_presented_fingerprint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::AcceptFingerprint,
            window,
            cx,
            async move { runtime.accept_presented_fingerprint(server_id).await },
            |_this, _profile, _window, _cx| {},
        );
    }

    /// Activates the first owner on an uninitialized server and enters the workspace.
    pub fn activate_owner(
        &mut self,
        code: &str,
        username: &str,
        password: &str,
        nickname: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let code = code.to_string();
        let username = username.to_string();
        let password = password.to_string();
        let nickname = nickname.map(str::to_string);
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::ActivateOwner,
            window,
            cx,
            async move {
                runtime
                    .activate_owner(server_id, code, username, password, nickname)
                    .await
            },
            |this, _unit, _window, _cx| {
                this.admin_cache.clear();
            },
        );
    }

    /// Signs into the active server.
    pub fn login(
        &mut self,
        username: &str,
        password: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let username = username.to_string();
        let password = password.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::AuthSubmit,
            window,
            cx,
            async move { runtime.login(server_id, username, password).await },
            |this, _unit, _window, _cx| {
                this.admin_cache.clear();
                this.selected_channel_id = this
                    .snapshot
                    .as_ref()
                    .and_then(|snap| snap.local_voice_channel_id());
            },
        );
    }

    /// Registers a new account on the active server and signs in.
    pub fn register(
        &mut self,
        username: &str,
        password: &str,
        nickname: Option<&str>,
        invite: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let username = username.to_string();
        let password = password.to_string();
        let nickname = nickname.map(str::to_string);
        let invite = invite.map(str::to_string);
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::AuthSubmit,
            window,
            cx,
            async move {
                runtime
                    .register(server_id, username, password, nickname, invite)
                    .await
            },
            |this, _unit, _window, _cx| {
                this.admin_cache.clear();
            },
        );
    }

    /// Signs out of the active server and closes overlays.
    pub fn logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        self.logout_server(server_id, window, cx);
    }

    // Clears active server overlays, transient menus, desktop audio sharing, and async caches
    // when signing out or revoking the current authenticated session.
    fn clear_active_session_ui_state(&mut self) {
        self.active_overlay = ActiveOverlay::None;
        self.member_menu = None;
        self.member_menu_detail = None;
        self.clear_capsule_flyout_state();
        self.selected_channel_id = None;
        self.local_audio.local_desktop_audio_sharing = false;
        self.local_audio.desktop_source = None;
        self.runtime
            .send_audio_command(LocalAudioCommand::StopDesktopAudio);
        let active_server_id = self.active_server_id.clone();
        self.voice_cues.clear_server(&active_server_id);
        self.reset_async_state();
    }

    /// Signs out of the specified `server_id` (clearing overlays and caches if it is active).
    pub fn logout_server(
        &mut self,
        server_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let runtime = self.runtime.clone();
        let target_id = server_id.clone();
        self.run_rpc_op(
            PendingOp::Logout,
            window,
            cx,
            async move { runtime.logout(server_id).await },
            move |this, _unit, _window, _cx| {
                this.server_menu = None;
                this.voice_cues.clear_server(&target_id);
                if this.active_server_id == target_id {
                    this.clear_active_session_ui_state();
                }
            },
        );
    }

    /// Returns the active server's configured activity visibility preference.
    pub fn activity_privacy(&self) -> ActivityPrivacy {
        if let Some(privacy) = self.server_activity_privacy.get(&self.active_server_id) {
            return *privacy;
        }
        let runtime_privacy = self
            .runtime
            .initial_activity_privacy(&self.active_server_id);
        if runtime_privacy != ActivityPrivacy::Public {
            return runtime_privacy;
        }
        self.snapshot
            .as_ref()
            .and_then(|snap| snap.self_state.presence.activity.as_ref())
            .map(|act| act.privacy)
            .unwrap_or(runtime_privacy)
    }

    /// Updates activity visibility for the currently active server while preserving the
    /// client's auto-detected activity details.
    pub fn set_activity_privacy(&mut self, privacy: ActivityPrivacy, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        self.server_activity_privacy
            .insert(server_id.clone(), privacy);
        let runtime = self.runtime.clone();
        cx.spawn(async move |_weak, _cx| {
            let _ = runtime.set_activity_privacy(server_id, privacy).await;
        })
        .detach();
        cx.notify();
    }

    /// Updates server-global presence availability status.
    pub fn set_presence_status(
        &mut self,
        status: PresenceStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = runtime.set_presence_status(server_id, status).await;
            if let Err(err) = res {
                let _ = weak.update_in(cx, |this, window, cx| {
                    this.handle_error(err, window, cx);
                });
            }
        })
        .detach();
    }

    /// Updates the current user's display nickname.
    pub fn update_self_nickname(
        &mut self,
        nickname: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let nickname = nickname.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::UpdateSelfNickname,
            window,
            cx,
            async move { runtime.update_self_nickname(server_id, nickname).await },
            |this, _unit, window, cx| {
                this.refresh_loaded_users(cx);
                window.push_notification(Notification::success(t!("app.common.save")), cx);
            },
        );
    }

    /// Opens the OS file picker to select an image file and launches the avatar cropper dialog
    /// before uploading the cropped result.
    pub fn pick_and_upload_self_avatar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_pending(&PendingOp::UploadSelfAvatar)
            || self.is_pending(&PendingOp::DeleteSelfAvatar)
        {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("app.personal_settings.upload_avatar").into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => {
                    let _ = weak.update_in(cx, |this, window, cx| {
                        this.handle_error(AppError::Internal(err.to_string()), window, cx);
                    });
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let load_result = cx
                .background_executor()
                .spawn(async move { load_crop_image_from_path(&path) })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| match load_result {
                Ok(loaded) => {
                    let store = cx.entity();
                    open_avatar_cropper_dialog(
                        loaded,
                        AvatarCropperOptions::default(),
                        move |cropped, window, cx| {
                            store.update(cx, |s, cx| {
                                s.set_self_avatar(Some(cropped), window, cx);
                            });
                        },
                        window,
                        cx,
                    );
                }
                Err(err) => this.handle_error(err, window, cx),
            });
        })
        .detach();
    }

    /// Uploads or removes the current user's avatar, relying on
    /// [`client_core::runtime::RuntimeEvent::AvatarUploadProgress`] for determinate progress updates.
    pub fn set_self_avatar(
        &mut self,
        avatar: Option<AvatarUploadInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_pending(&PendingOp::UploadSelfAvatar)
            || self.is_pending(&PendingOp::DeleteSelfAvatar)
        {
            return;
        }
        let op = if avatar.is_some() {
            PendingOp::UploadSelfAvatar
        } else {
            PendingOp::DeleteSelfAvatar
        };
        let server_id = self.active_server_id.clone();
        let server_id_done = server_id.clone();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move { runtime.set_self_avatar(server_id, avatar).await },
            move |this, uploaded_filename, window, cx| {
                this.avatar_upload_progress = None;
                if let Some(filename) = uploaded_filename {
                    this.prefetch_avatar(&server_id_done, &filename, cx);
                    window.push_notification(
                        Notification::success(t!("app.account_settings.avatar_updated")),
                        cx,
                    );
                } else {
                    window.push_notification(
                        Notification::success(t!("app.account_settings.avatar_removed")),
                        cx,
                    );
                }
                this.refresh_loaded_users(cx);
            },
        );
    }

    /// Changes the current user's password and triggers forced session revocation.
    pub fn change_self_password(
        &mut self,
        old_password: &str,
        new_password: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let old_password = old_password.to_string();
        let new_password = new_password.to_string();
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::ChangeSelfPassword,
            window,
            cx,
            async move {
                runtime
                    .change_self_password(server_id, old_password, new_password)
                    .await
            },
            |this, _unit, _window, _cx| {
                this.clear_active_session_ui_state();
            },
        );
    }
}

fn url_matches_issuer(url: &str, issuer: &str) -> bool {
    let Some((url_origin, url_rest)) = split_normalized_origin(url) else {
        return false;
    };
    let Some((issuer_origin, issuer_rest)) = split_normalized_origin(issuer) else {
        return false;
    };
    if url_origin != issuer_origin {
        return false;
    }
    let issuer_path = issuer_rest.trim_end_matches('/');
    if issuer_path.is_empty() {
        return url_rest.is_empty()
            || url_rest.starts_with('/')
            || url_rest.starts_with('?')
            || url_rest.starts_with('#');
    }
    match url_rest.strip_prefix(issuer_path) {
        Some("") => true,
        Some(rest) => rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('#'),
        None => false,
    }
}

fn split_normalized_origin(raw: &str) -> Option<(String, &str)> {
    let trimmed = raw.trim();
    let (scheme_raw, after_scheme) = trimmed.split_once("://")?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let auth_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..auth_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let rest = &after_scheme[auth_end..];
    let lower_auth = authority.to_ascii_lowercase();
    let normalized_auth = match (scheme.as_str(), lower_auth.as_str()) {
        ("https", a) if a.ends_with(":443") => &a[..a.len() - 4],
        ("http", a) if a.ends_with(":80") => &a[..a.len() - 3],
        (_, a) => a,
    };
    Some((format!("{scheme}://{normalized_auth}"), rest))
}

#[cfg(test)]
mod tests {
    use super::url_matches_issuer;

    #[test]
    fn url_matches_issuer_enforces_boundary() {
        assert!(url_matches_issuer(
            "https://pass.zephyrvox.top",
            "https://pass.zephyrvox.top"
        ));
        assert!(url_matches_issuer(
            "HTTPS://PASS.ZEPHYRVOX.TOP:443/settings/profile",
            "https://pass.zephyrvox.top/"
        ));
        assert!(url_matches_issuer(
            "https://pass.zephyrvox.top?tab=avatar",
            "https://pass.zephyrvox.top"
        ));
        assert!(!url_matches_issuer(
            "https://pass.zephyrvox.top.evil.example/settings",
            "https://pass.zephyrvox.top"
        ));
        assert!(!url_matches_issuer(
            "https://pass.zephyrvox.top@evil.example/settings",
            "https://pass.zephyrvox.top"
        ));
        assert!(!url_matches_issuer(
            "https://example.com",
            "https://pass.zephyrvox.top"
        ));
    }
}
