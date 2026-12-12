//! Server profile lifecycle, onboarding/auth, presence, and self-account actions on [`AppStore`].

use crate::app::{ActiveOverlay, AppStore, PendingOp};
use crate::model::{ActivityPrivacy, PresenceStatus, ServerCard, UserActivity};
use crate::runtime::LocalAudioCommand;
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::{Context, Window};
use rust_i18n::t;

impl AppStore {
    /// Adds a new community server from a parsed [`ServerCard`] and focuses it.
    pub fn add_server(&mut self, card: ServerCard, window: &mut Window, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            PendingOp::AddServer,
            window,
            cx,
            async move { runtime.add_server(card).await },
            |this, profile, _window, _cx| {
                this.active_server_id = profile.id;
                this.active_overlay = ActiveOverlay::None;
                this.admin_cache.clear();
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
                this.server_activity_privacy.remove(&target_id);
                if removed_active {
                    let remaining = this.runtime.initial_servers();
                    this.servers = remaining;
                    this.active_server_id = this
                        .servers
                        .first()
                        .map(|srv| srv.id.clone())
                        .unwrap_or_default();
                    this.snapshot = this.runtime.initial_snapshot(&this.active_server_id);
                    this.active_overlay = ActiveOverlay::None;
                    this.member_menu = None;
                    this.member_menu_detail = None;
                    this.clear_capsule_flyout_state();
                    this.selected_channel_id = this
                        .snapshot
                        .as_ref()
                        .and_then(|snap| snap.local_voice_channel_id());
                    this.local_voice_validating = false;
                    this.pending_join_cue_channel = None;
                    this.local_audio.local_desktop_audio_sharing = false;
                    this.local_audio.desktop_source = None;
                    this.runtime
                        .send_audio_command(LocalAudioCommand::StopDesktopAudio);
                    this.precondition_conflict = false;
                    this.created_invite_reveal = None;
                    this.admin_cache.clear();
                }
                if close_dialog {
                    window.close_dialog(cx);
                }
            },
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
                if this.active_server_id == target_id {
                    this.active_overlay = ActiveOverlay::None;
                    this.member_menu = None;
                    this.member_menu_detail = None;
                    this.clear_capsule_flyout_state();
                    this.selected_channel_id = None;
                    this.reset_async_state();
                }
            },
        );
    }

    /// Returns the active server's configured activity visibility preference.
    pub fn activity_privacy(&self) -> ActivityPrivacy {
        if let Some(privacy) = self.server_activity_privacy.get(&self.active_server_id) {
            return *privacy;
        }
        self.snapshot
            .as_ref()
            .and_then(|snap| snap.self_state.presence.activity.as_ref())
            .map(|act| act.privacy)
            .unwrap_or(ActivityPrivacy::Public)
    }

    /// Updates activity visibility for the currently active server while preserving the
    /// client's auto-detected activity details.
    pub fn set_activity_privacy(&mut self, privacy: ActivityPrivacy, cx: &mut Context<Self>) {
        let server_id = self.active_server_id.clone();
        self.server_activity_privacy
            .insert(server_id.clone(), privacy);
        if let Some(snap) = self.snapshot.as_ref() {
            let status = snap.self_state.presence.status;
            let activity = snap.self_state.presence.activity.clone().map(|mut act| {
                act.privacy = privacy;
                act
            });
            let runtime = self.runtime.clone();
            cx.spawn(async move |_weak, _cx| {
                let _ = runtime.set_presence(server_id, status, activity).await;
            })
            .detach();
        }
        cx.notify();
    }

    /// Updates server-global presence status and optional activity.
    pub fn set_presence(
        &mut self,
        status: PresenceStatus,
        activity: Option<UserActivity>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let res = runtime.set_presence(server_id, status, activity).await;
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

    /// Uploads or removes the current user's avatar, relying on
    /// [`crate::runtime::RuntimeEvent::AvatarUploadProgress`] for determinate progress updates.
    pub fn set_self_avatar(
        &mut self,
        avatar: Option<String>,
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
        let runtime = self.runtime.clone();
        self.run_rpc_op(
            op,
            window,
            cx,
            async move { runtime.set_self_avatar(server_id, avatar).await },
            |this, _unit, _window, cx| {
                this.avatar_upload_progress = None;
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
                this.active_overlay = ActiveOverlay::None;
                this.admin_cache.clear();
            },
        );
    }
}
