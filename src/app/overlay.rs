//! Navigation, overlay, context menu, hover flyout, appearance, and window-close UI state
//! methods on [`AppStore`].

use crate::app::{ActiveOverlay, AppStore, CapsuleFlyout, MemberContextMenu, ServerContextMenu};
use crate::fonts::apply_global_font;
use crate::i18n::{AppLocale, set_app_locale};
use client_core::model::{CloseWindowAction, CloseWindowBehavior, Permission, SnowflakeId};
use gpui_kit::component::{Theme, ThemeMode, WindowExt as _, notification::Notification};
use gpui_kit::{App, ClipboardItem, Context, Window};
use rust_i18n::t;
use std::time::Duration;

impl AppStore {
    /// Switches the active server entry and notifies the runtime so it can synchronize or emit
    /// cold-start loading state for the newly focused server.
    pub fn select_server(&mut self, server_id: String, cx: &mut Context<Self>) {
        if self.active_server_id == server_id && self.active_overlay == ActiveOverlay::None {
            if self.selected_channel_id.take().is_some() {
                cx.notify();
            }
            return;
        }
        self.focus_server(server_id, cx);
    }

    /// Centralizes every active-server transition (`select_server`, `add_server`, `remove_server`,
    /// and `ServersChanged` fallback) so snapshot, channel selection, admin caches, and runtime
    /// active-server routing never drift out of sync.
    pub(super) fn focus_server(&mut self, server_id: String, cx: &mut Context<Self>) {
        self.active_server_id = server_id.clone();
        self.active_overlay = ActiveOverlay::None;
        self.member_menu = None;
        self.member_menu_detail = None;
        self.server_menu = None;
        self.clear_capsule_flyout_state();
        self.precondition_conflict = false;
        self.created_invite_reveal = None;
        self.reset_async_state();

        self.snapshot = (!server_id.is_empty())
            .then(|| self.runtime.initial_snapshot(&server_id))
            .flatten();
        self.voice_exit_cue =
            crate::app::voice::VoiceExitCueTracker::from_snapshot(self.snapshot.as_deref());
        self.selected_channel_id = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id());

        if !server_id.is_empty() {
            self.runtime.set_active_server(&server_id);
        }
        self.debug_state = (!server_id.is_empty())
            .then(|| self.runtime.debug().and_then(|d| d.debug_state(&server_id)))
            .flatten();
        self.prefetch_snapshot_avatars(cx);
        if self
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.has_server_perm(Permission::UserRead))
        {
            self.ensure_users(cx);
        }
        self.persist_settings();
        self.sync_tray_voice_state();
        cx.notify();
    }

    /// Selects a channel to preview or focus in the center stage without changing voice.
    ///
    /// Automatically expands the channel's parent group in the left sidebar if it was collapsed,
    /// so jumping to a channel from the title bar or floating voice capsule reveals it in context.
    pub fn select_channel(&mut self, channel_id: Option<SnowflakeId>, cx: &mut Context<Self>) {
        self.selected_channel_id = channel_id;
        if let Some(ch_id) = channel_id
            && let Some(group_id) = self
                .snapshot
                .as_ref()
                .and_then(|snap| snap.channel_by_id(ch_id))
                .and_then(|ch| ch.group_id)
        {
            self.collapsed_groups.remove(&group_id);
        }
        cx.notify();
    }

    /// Toggles collapsed state for a channel group in the left sidebar.
    pub fn toggle_group_collapsed(&mut self, group_id: SnowflakeId, cx: &mut Context<Self>) {
        if !self.collapsed_groups.remove(&group_id) {
            self.collapsed_groups.insert(group_id);
        }
        cx.notify();
    }

    /// Toggles visibility of the right-hand member directory.
    pub fn toggle_right_sidebar(&mut self, cx: &mut Context<Self>) {
        self.right_sidebar_open = !self.right_sidebar_open;
        self.persist_settings();
        cx.notify();
    }

    /// Opens or closes an application overlay view.
    pub fn set_overlay(&mut self, overlay: ActiveOverlay, cx: &mut Context<Self>) {
        if !matches!(overlay, ActiveOverlay::AppSettings(_))
            && self.active_hotkey_recorder.take().is_some()
        {
            self.window_host.set_hotkeys_suspended(false);
        }
        self.active_overlay = overlay;
        self.member_menu = None;
        self.member_menu_detail = None;
        self.server_menu = None;
        self.clear_capsule_flyout_state();
        self.precondition_conflict = false;
        cx.notify();
    }

    // Resets hover flyout state and cancels any pending grace-close timer without notifying.
    pub(super) fn clear_capsule_flyout_state(&mut self) {
        self.capsule_flyout = None;
        self.desktop_other_sources_open = false;
        self.desktop_trigger_hovered = false;
        self.capsule_trigger_hovered = false;
        self.capsule_panel_hovered = false;
        self.capsule_submenu_hovered = false;
        self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
        self.capsule_flyout_close_task = None;
    }

    /// Returns the currently open floating voice bar hover flyout, if any.
    pub fn capsule_flyout(&self) -> Option<CapsuleFlyout> {
        self.capsule_flyout
    }

    /// Returns whether the cascading "Other Sources" submenu inside the desktop-audio flyout is open.
    pub fn desktop_other_sources_open(&self) -> bool {
        self.desktop_other_sources_open
    }

    /// Tracks whether the pointer is over the click-opened desktop-audio trigger button.
    pub fn set_desktop_trigger_hovered(&mut self, hovered: bool) {
        self.desktop_trigger_hovered = hovered;
    }

    /// Returns whether the pointer is over the click-opened desktop-audio trigger button.
    pub fn is_desktop_trigger_hovered(&self) -> bool {
        self.desktop_trigger_hovered
    }

    /// Returns whether the pointer is over the cascading desktop-audio window submenu.
    pub fn is_capsule_submenu_hovered(&self) -> bool {
        self.capsule_submenu_hovered
    }

    /// Opens or closes the click-triggered desktop-audio source picker popup.
    pub fn toggle_desktop_audio_flyout(&mut self, cx: &mut Context<Self>) {
        self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
        self.capsule_flyout_close_task = None;
        self.desktop_other_sources_open = false;
        self.capsule_panel_hovered = false;
        self.capsule_submenu_hovered = false;
        if self.capsule_flyout == Some(CapsuleFlyout::DesktopAudio) {
            self.capsule_flyout = None;
        } else {
            self.capsule_trigger_hovered = false;
            self.capsule_flyout = Some(CapsuleFlyout::DesktopAudio);
        }
        cx.notify();
    }

    /// Updates pointer hover state for a floating voice bar trigger button.
    pub fn set_capsule_trigger_hovered(
        &mut self,
        flyout: CapsuleFlyout,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            self.capsule_trigger_hovered = true;
            self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
            self.capsule_flyout_close_task = None;
            let changed = self.capsule_flyout != Some(flyout);
            if changed {
                self.capsule_panel_hovered = false;
                self.capsule_submenu_hovered = false;
                if flyout != CapsuleFlyout::DesktopAudio {
                    self.desktop_other_sources_open = false;
                }
            }
            self.capsule_flyout = Some(flyout);
            if changed {
                cx.notify();
            }
        } else if self.capsule_flyout == Some(flyout) {
            self.capsule_trigger_hovered = false;
            self.maybe_schedule_close_capsule_flyout(cx);
        }
    }

    /// Updates pointer hover state for the open floating voice bar flyout surface.
    pub fn set_capsule_panel_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.capsule_panel_hovered = hovered;
        if hovered {
            self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
            self.capsule_flyout_close_task = None;
        } else {
            self.maybe_schedule_close_capsule_flyout(cx);
        }
    }

    /// Updates pointer hover state for the cascading desktop-audio window submenu.
    pub fn set_capsule_submenu_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.capsule_submenu_hovered = hovered;
        if hovered {
            self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
            self.capsule_flyout_close_task = None;
        } else {
            self.maybe_schedule_close_capsule_flyout(cx);
        }
    }

    // Schedules dismissal only when pointer is outside the trigger, flyout, and nested submenu.
    fn maybe_schedule_close_capsule_flyout(&mut self, cx: &mut Context<Self>) {
        if self.capsule_flyout.is_none()
            || self.capsule_flyout == Some(CapsuleFlyout::DesktopAudio)
            || self.capsule_trigger_hovered
            || self.capsule_panel_hovered
            || self.capsule_submenu_hovered
        {
            return;
        }
        self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
        let generation = self.capsule_flyout_gen;
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.capsule_flyout_gen == generation
                    && !this.capsule_trigger_hovered
                    && !this.capsule_panel_hovered
                    && !this.capsule_submenu_hovered
                    && this.capsule_flyout.is_some()
                {
                    this.clear_capsule_flyout_state();
                    cx.notify();
                }
            });
        });
        self.capsule_flyout_close_task = Some(task);
    }

    /// Immediately dismisses any open floating voice bar hover flyout.
    pub fn close_capsule_flyout(&mut self, cx: &mut Context<Self>) {
        if self.capsule_flyout.is_some() || self.desktop_other_sources_open {
            self.clear_capsule_flyout_state();
            cx.notify();
        }
    }

    /// Opens or closes the cascading running-windows submenu inside the desktop-audio flyout.
    pub fn set_desktop_other_sources_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.capsule_flyout_gen = self.capsule_flyout_gen.wrapping_add(1);
        self.capsule_flyout_close_task = None;
        if !open {
            self.capsule_submenu_hovered = false;
        }
        if self.desktop_other_sources_open != open {
            self.desktop_other_sources_open = open;
            cx.notify();
        }
    }

    /// Returns the currently open right-click member context menu, if any.
    pub fn member_menu(&self) -> Option<MemberContextMenu> {
        self.member_menu
    }

    /// Opens or repositions the right-click member context menu at the cursor click position,
    /// using cached admin user details when available and triggering an async fetch otherwise.
    pub fn open_member_menu(&mut self, menu: MemberContextMenu, cx: &mut Context<Self>) {
        let can_read = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.has_server_perm(Permission::UserRead));
        self.member_menu_detail = if can_read {
            if let Some(users) = self.admin_cache.users.data() {
                users.iter().find(|u| u.id == menu.user_id).cloned()
            } else {
                // Hydrate detailed user metadata asynchronously without blocking the UI thread.
                self.ensure_users(cx);
                None
            }
        } else {
            None
        };
        self.server_menu = None;
        self.member_menu = Some(menu);
        cx.notify();
    }

    /// Dismisses any open right-click member context menu.
    pub fn close_member_menu(&mut self, cx: &mut Context<Self>) {
        if self.member_menu.take().is_some() {
            self.member_menu_detail = None;
            cx.notify();
        }
    }

    /// Returns the currently open right-click server rail context menu, if any.
    pub fn server_menu(&self) -> Option<&ServerContextMenu> {
        self.server_menu.as_ref()
    }

    /// Opens or repositions the right-click server rail context menu at the cursor coordinates.
    pub fn open_server_menu(&mut self, menu: ServerContextMenu, cx: &mut Context<Self>) {
        self.member_menu = None;
        self.member_menu_detail = None;
        self.clear_capsule_flyout_state();
        self.server_menu = Some(menu);
        cx.notify();
    }

    /// Dismisses any open right-click server rail context menu.
    pub fn close_server_menu(&mut self, cx: &mut Context<Self>) {
        if self.server_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Toggles the Stage-1 UI Debug Panel.
    pub fn toggle_debug_panel(&mut self, cx: &mut Context<Self>) {
        self.debug_panel_open = !self.debug_panel_open;
        cx.notify();
    }

    /// Updates the live member directory nickname filter.
    pub fn set_member_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.member_search_query = query;
        cx.notify();
    }

    /// Switches GPUI theme mode between Dark and Light immediately.
    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.theme_mode = mode;
        Theme::change(mode, None, cx);
        apply_global_font(cx);
        self.persist_settings();
        cx.notify();
    }

    /// Switches application and `gpui-component` locale immediately without restart.
    pub fn set_locale(&mut self, locale: AppLocale, cx: &mut Context<Self>) {
        self.locale = locale;
        self.persisted_locale = Some(locale.code().to_owned());
        set_app_locale(locale);
        self.sync_tray_voice_state();
        self.persist_settings();
        cx.refresh_windows();
        cx.notify();
    }

    /// Updates the configured main-window close behavior preference.
    pub fn set_close_window_behavior(
        &mut self,
        behavior: CloseWindowBehavior,
        cx: &mut Context<Self>,
    ) {
        self.close_window_behavior = behavior;
        match behavior {
            CloseWindowBehavior::HideToTray => {
                self.last_close_action = CloseWindowAction::HideToTray;
            }
            CloseWindowBehavior::Quit => {
                self.last_close_action = CloseWindowAction::Quit;
            }
            CloseWindowBehavior::Ask => {}
        }
        self.persist_settings();
        cx.notify();
    }

    /// Marks whether the close confirmation dialog is currently open.
    pub fn set_close_dialog_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.close_dialog_open != open {
            self.close_dialog_open = open;
            cx.notify();
        }
    }

    /// Records the user's confirmed close-dialog choice and optionally persists it so future
    /// window close requests execute without prompting.
    pub fn record_close_choice(
        &mut self,
        action: CloseWindowAction,
        remember: bool,
        cx: &mut Context<Self>,
    ) {
        self.last_close_action = action;
        self.close_window_behavior = self
            .close_window_behavior
            .apply_dialog_choice(action, remember);
        self.close_dialog_open = false;
        self.persist_settings();
        cx.notify();
    }

    /// Copies text to the OS clipboard and shows a short confirmation toast.
    pub fn copy_text(text: impl Into<String>, window: &mut Window, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
        window.push_notification(Notification::success(t!("app.common.copied")), cx);
    }
}
