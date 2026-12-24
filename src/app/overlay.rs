//! Navigation, overlay, context menu, hover flyout, appearance, and window-close UI state
//! methods on [`AppStore`].

use crate::app::{ActiveOverlay, AppStore, CapsuleFlyout, MemberContextMenu, ServerContextMenu};
use crate::fonts::apply_global_typography;
use crate::i18n::{AppLocale, set_app_locale};
use client_core::model::{
    CloseWindowAction, CloseWindowBehavior, Permission, SnowflakeId, UiScalePreference,
};
use gpui_kit::component::{Theme, ThemeMode, WindowExt as _, notification::Notification};
use gpui_kit::{App, ClipboardItem, Context, Window};
use rust_i18n::t;
use std::time::Duration;

// Close-timer action requested after mutating [`CapsuleFlyoutState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlyoutSchedule {
    NoChange,
    CancelClose,
    ScheduleClose,
}

// Pure state machine coordinating active capsule flyouts, hover regions, pointer drag guards,
// and grace-close timer generations.
#[derive(Debug, Default)]
pub(super) struct CapsuleFlyoutState {
    pub(super) active: Option<CapsuleFlyout>,
    pub(super) desktop_other_sources_open: bool,
    pub(super) desktop_trigger_hovered: bool,
    trigger_hovered: bool,
    panel_hovered: bool,
    panel_interacting: bool,
    submenu_hovered: bool,
    close_gen: u64,
}

impl CapsuleFlyoutState {
    // Clears transient panel, pointer-drag, and submenu hover flags.
    fn clear_panel_flags(&mut self) {
        self.panel_hovered = false;
        self.panel_interacting = false;
        self.submenu_hovered = false;
    }

    // Resets all active flyout, hover, and interaction state and invalidates pending close timers.
    fn reset(&mut self) {
        self.active = None;
        self.desktop_other_sources_open = false;
        self.desktop_trigger_hovered = false;
        self.trigger_hovered = false;
        self.clear_panel_flags();
        self.bump_close_gen();
    }

    // Advances the generation counter so any already-scheduled grace-close task becomes a no-op.
    fn bump_close_gen(&mut self) -> u64 {
        self.close_gen = self.close_gen.wrapping_add(1);
        self.close_gen
    }

    // Returns whether any trigger, panel, submenu, or active pointer interaction should keep a
    // hover flyout mounted.
    fn is_keepalive(&self) -> bool {
        self.trigger_hovered || self.panel_hovered || self.panel_interacting || self.submenu_hovered
    }

    // Returns whether leaving hover/interaction should start the 220ms dismissal grace timer.
    fn should_schedule_close(&self) -> bool {
        self.active.is_some()
            && self.active != Some(CapsuleFlyout::DesktopAudio)
            && !self.is_keepalive()
    }

    // Cancels pending dismissal when `keepalive` turns true or requests scheduling when false.
    fn resolve_keepalive_schedule(&mut self, keepalive: bool) -> FlyoutSchedule {
        if keepalive {
            self.bump_close_gen();
            FlyoutSchedule::CancelClose
        } else if self.should_schedule_close() {
            FlyoutSchedule::ScheduleClose
        } else {
            FlyoutSchedule::NoChange
        }
    }

    // Advances the generation counter and returns the new token when a close timer is warranted.
    fn prepare_close_timer(&mut self) -> Option<u64> {
        if !self.should_schedule_close() {
            return None;
        }
        Some(self.bump_close_gen())
    }

    // Dismisses the active hover flyout only if the firing timer still matches the latest
    // generation and no hover or pointer interaction keeps it open.
    fn finish_close_timer(&mut self, generation: u64) -> bool {
        if self.close_gen == generation && self.active.is_some() && !self.is_keepalive() {
            self.reset();
            true
        } else {
            false
        }
    }

    // Updates the click-opened desktop audio picker state.
    fn toggle_desktop_audio(&mut self) {
        self.bump_close_gen();
        self.desktop_other_sources_open = false;
        self.clear_panel_flags();
        if self.active == Some(CapsuleFlyout::DesktopAudio) {
            self.active = None;
        } else {
            self.trigger_hovered = false;
            self.active = Some(CapsuleFlyout::DesktopAudio);
        }
    }

    // Updates trigger hover state, returning `(flyout_changed, close_timer_action)`.
    fn set_trigger_hovered(
        &mut self,
        flyout: CapsuleFlyout,
        hovered: bool,
    ) -> (bool, FlyoutSchedule) {
        if hovered {
            self.trigger_hovered = true;
            self.bump_close_gen();
            let changed = self.active != Some(flyout);
            if changed {
                self.clear_panel_flags();
                if flyout != CapsuleFlyout::DesktopAudio {
                    self.desktop_other_sources_open = false;
                }
            }
            self.active = Some(flyout);
            (changed, FlyoutSchedule::CancelClose)
        } else if self.active == Some(flyout) {
            self.trigger_hovered = false;
            let schedule = if self.should_schedule_close() {
                FlyoutSchedule::ScheduleClose
            } else {
                FlyoutSchedule::NoChange
            };
            (false, schedule)
        } else {
            (false, FlyoutSchedule::NoChange)
        }
    }

    // Updates whether the cursor is over the open flyout surface.
    fn set_panel_hovered(&mut self, hovered: bool) -> FlyoutSchedule {
        self.panel_hovered = hovered;
        self.resolve_keepalive_schedule(hovered)
    }

    // Updates whether a left-button press/drag inside the open flyout is active.
    fn set_panel_interacting(&mut self, interacting: bool) -> FlyoutSchedule {
        self.panel_interacting = interacting;
        self.resolve_keepalive_schedule(interacting)
    }

    // Updates whether the cursor is over the cascading desktop-audio window submenu.
    fn set_submenu_hovered(&mut self, hovered: bool) -> FlyoutSchedule {
        self.submenu_hovered = hovered;
        self.resolve_keepalive_schedule(hovered)
    }

    // Updates cascading submenu visibility, cancelling pending close timers and returning whether
    // `desktop_other_sources_open` changed.
    fn set_desktop_other_sources_open(&mut self, open: bool) -> bool {
        self.bump_close_gen();
        if !open {
            self.submenu_hovered = false;
        }
        let changed = self.desktop_other_sources_open != open;
        self.desktop_other_sources_open = open;
        changed
    }

    // Clears transient hover and interaction flags when the window loses activation.
    fn on_window_deactivated(&mut self) -> FlyoutSchedule {
        self.desktop_trigger_hovered = false;
        self.trigger_hovered = false;
        self.clear_panel_flags();
        if self.should_schedule_close() {
            FlyoutSchedule::ScheduleClose
        } else {
            FlyoutSchedule::NoChange
        }
    }
}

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
        self.background_state.release_source_cache();
        self.member_menu = None;
        self.member_menu_detail = None;
        self.server_menu = None;
        self.zephyrpass_menu_open = false;
        self.clear_capsule_flyout_state();
        self.precondition_conflict = false;
        self.created_invite_reveal = None;
        self.zephyrpass_invite_needed_server = None;
        self.reset_async_state();

        self.snapshot = (!server_id.is_empty())
            .then(|| self.runtime.initial_snapshot(&server_id))
            .flatten();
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
        if !matches!(overlay, ActiveOverlay::AppSettings(_)) {
            self.background_state.release_source_cache();
            if self.active_hotkey_recorder.take().is_some() {
                self.window_host.set_hotkeys_suspended(false);
            }
        }
        if matches!(overlay, ActiveOverlay::AppSettings(_)) {
            self.refresh_log_stats(cx);
            self.refresh_recording_stats(cx);
            self.runtime.refresh_running_audio_windows();
        }
        self.active_overlay = overlay;
        self.member_menu = None;
        self.member_menu_detail = None;
        self.server_menu = None;
        self.zephyrpass_menu_open = false;
        self.clear_capsule_flyout_state();
        self.precondition_conflict = false;
        cx.notify();
    }

    // Resets hover flyout state and cancels any pending grace-close timer without notifying.
    pub(super) fn clear_capsule_flyout_state(&mut self) {
        self.capsule_flyout.reset();
        self.capsule_flyout_close_task = None;
    }

    // Applies the timer action produced by a [`CapsuleFlyoutState`] transition.
    fn apply_flyout_schedule(&mut self, schedule: FlyoutSchedule, cx: &mut Context<Self>) {
        match schedule {
            FlyoutSchedule::NoChange => {}
            FlyoutSchedule::CancelClose => {
                self.capsule_flyout_close_task = None;
            }
            FlyoutSchedule::ScheduleClose => {
                self.maybe_schedule_close_capsule_flyout(cx);
            }
        }
    }

    /// Returns the currently open floating voice bar hover flyout, if any.
    pub fn capsule_flyout(&self) -> Option<CapsuleFlyout> {
        self.capsule_flyout.active
    }

    /// Returns whether the cascading "Other Sources" submenu inside the desktop-audio flyout is open.
    pub fn desktop_other_sources_open(&self) -> bool {
        self.capsule_flyout.desktop_other_sources_open
    }

    /// Tracks whether the pointer is over the click-opened desktop-audio trigger button.
    pub fn set_desktop_trigger_hovered(&mut self, hovered: bool) {
        self.capsule_flyout.desktop_trigger_hovered = hovered;
    }

    /// Returns whether the pointer is over the click-opened desktop-audio trigger button.
    pub fn is_desktop_trigger_hovered(&self) -> bool {
        self.capsule_flyout.desktop_trigger_hovered
    }

    /// Returns whether the pointer is over the cascading desktop-audio window submenu.
    pub fn is_capsule_submenu_hovered(&self) -> bool {
        self.capsule_flyout.submenu_hovered
    }

    /// Opens or closes the click-triggered desktop-audio source picker popup.
    pub fn toggle_desktop_audio_flyout(&mut self, cx: &mut Context<Self>) {
        if !self.desktop_audio_supported {
            return;
        }
        self.zephyrpass_menu_open = false;
        self.capsule_flyout_close_task = None;
        self.capsule_flyout.toggle_desktop_audio();
        cx.notify();
    }

    /// Updates pointer hover state for a floating voice bar trigger button.
    pub fn set_capsule_trigger_hovered(
        &mut self,
        flyout: CapsuleFlyout,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let (changed, schedule) = self.capsule_flyout.set_trigger_hovered(flyout, hovered);
        self.apply_flyout_schedule(schedule, cx);
        if changed {
            self.zephyrpass_menu_open = false;
            cx.notify();
        }
    }

    /// Updates pointer hover state for the open floating voice bar flyout surface.
    pub fn set_capsule_panel_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let schedule = self.capsule_flyout.set_panel_hovered(hovered);
        self.apply_flyout_schedule(schedule, cx);
    }

    /// Updates whether a left-button press/drag initiated inside the active hover flyout is in
    /// progress, keeping the panel open while GPUI active drags suppress `on_hover` or while the
    /// cursor temporarily drags outside panel bounds.
    pub fn set_capsule_panel_interacting(&mut self, interacting: bool, cx: &mut Context<Self>) {
        let schedule = self.capsule_flyout.set_panel_interacting(interacting);
        self.apply_flyout_schedule(schedule, cx);
    }

    /// Updates pointer hover state for the cascading desktop-audio window submenu.
    pub fn set_capsule_submenu_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let schedule = self.capsule_flyout.set_submenu_hovered(hovered);
        self.apply_flyout_schedule(schedule, cx);
    }

    /// Clears transient hover and pointer-drag keepalive flags when the window loses focus so
    /// interrupted drags never leave a hover flyout pinned open.
    pub fn on_window_deactivated(&mut self, cx: &mut Context<Self>) {
        self.zephyrpass_trigger_hovered = false;
        let schedule = self.capsule_flyout.on_window_deactivated();
        self.apply_flyout_schedule(schedule, cx);
    }

    /// Refreshes signed-in ZephyrPass profiles when the desktop window regains focus, bypassing
    /// the background cooldown when returning from an external ZephyrPass management page.
    pub fn on_window_activated(&mut self) {
        let force = std::mem::take(&mut self.zephyrpass_manage_opened);
        self.runtime.refresh_zephyrpass_profiles(force);
    }

    // Schedules dismissal only when pointer is outside the trigger, flyout, and nested submenu,
    // and no pointer drag interaction is active.
    fn maybe_schedule_close_capsule_flyout(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.capsule_flyout.prepare_close_timer() else {
            return;
        };
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.capsule_flyout.finish_close_timer(generation) {
                    this.capsule_flyout_close_task = None;
                    cx.notify();
                }
            });
        });
        self.capsule_flyout_close_task = Some(task);
    }

    /// Immediately dismisses any open floating voice bar hover flyout.
    pub fn close_capsule_flyout(&mut self, cx: &mut Context<Self>) {
        if self.capsule_flyout.active.is_some() || self.capsule_flyout.desktop_other_sources_open {
            self.clear_capsule_flyout_state();
            cx.notify();
        }
    }

    /// Opens or closes the cascading running-windows submenu inside the desktop-audio flyout.
    pub fn set_desktop_other_sources_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.capsule_flyout_close_task = None;
        if self.capsule_flyout.set_desktop_other_sources_open(open) {
            cx.notify();
        }
    }

    /// Returns the monotonic generation counter incremented each time a right-click context menu
    /// opens or repositions, used to key fresh entrance animations and reset scroll offsets.
    pub fn context_menu_seq(&self) -> u64 {
        self.context_menu_seq
    }

    /// Returns the currently open right-click member context menu, if any.
    pub fn member_menu(&self) -> Option<MemberContextMenu> {
        self.member_menu
    }

    /// Opens or repositions the right-click member context menu at the cursor click position,
    /// using cached admin user details when available and triggering an async fetch otherwise.
    pub fn open_member_menu(&mut self, menu: MemberContextMenu, cx: &mut Context<Self>) {
        let (can_read, member_avatar) = self
            .snapshot
            .as_ref()
            .map(|s| {
                let avatar = if s.self_state.id == menu.user_id {
                    s.self_state.avatar.clone()
                } else {
                    s.users
                        .iter()
                        .find(|u| u.id == menu.user_id)
                        .and_then(|u| u.avatar.clone())
                };
                (s.has_server_perm(Permission::UserRead), avatar)
            })
            .unwrap_or((false, None));
        if let Some(avatar) = member_avatar {
            let sid = self.active_server_id.clone();
            self.prefetch_avatar(&sid, &avatar, cx);
        }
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
        self.zephyrpass_menu_open = false;
        self.context_menu_seq = self.context_menu_seq.wrapping_add(1);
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
        self.zephyrpass_menu_open = false;
        self.clear_capsule_flyout_state();
        self.context_menu_seq = self.context_menu_seq.wrapping_add(1);
        self.server_menu = Some(menu);
        cx.notify();
    }

    /// Dismisses any open right-click server rail context menu.
    pub fn close_server_menu(&mut self, cx: &mut Context<Self>) {
        if self.server_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Returns whether the bottom-left ZephyrPass account popover is currently open.
    pub fn zephyrpass_menu_open(&self) -> bool {
        self.zephyrpass_menu_open
    }

    /// Tracks whether the pointer is currently hovering the bottom-left ZephyrPass trigger tile.
    pub fn set_zephyrpass_trigger_hovered(&mut self, hovered: bool) {
        self.zephyrpass_trigger_hovered = hovered;
    }

    /// Returns whether the pointer is currently hovering the bottom-left ZephyrPass trigger tile.
    pub fn is_zephyrpass_trigger_hovered(&self) -> bool {
        self.zephyrpass_trigger_hovered
    }

    /// Toggles the bottom-left ZephyrPass account popover while closing competing popups.
    pub fn toggle_zephyrpass_menu(&mut self, cx: &mut Context<Self>) {
        let next = !self.zephyrpass_menu_open;
        if next {
            self.member_menu = None;
            self.member_menu_detail = None;
            self.server_menu = None;
            self.clear_capsule_flyout_state();
        }
        self.zephyrpass_menu_open = next;
        cx.notify();
    }

    /// Dismisses the bottom-left ZephyrPass account popover when open.
    pub fn close_zephyrpass_menu(&mut self, cx: &mut Context<Self>) {
        if self.zephyrpass_menu_open {
            self.zephyrpass_menu_open = false;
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
        apply_global_typography(self.ui_scale, cx);
        self.persist_settings();
        cx.notify();
    }

    /// Switches the device-local desktop UI scale (`100%`–`200%`) immediately without restart.
    pub fn set_ui_scale(&mut self, scale: UiScalePreference, cx: &mut Context<Self>) {
        if self.ui_scale == scale {
            return;
        }
        self.ui_scale = scale;
        apply_global_typography(scale, cx);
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

#[cfg(test)]
mod tests {
    use super::{CapsuleFlyoutState, FlyoutSchedule};
    use crate::app::CapsuleFlyout;

    #[test]
    fn dragging_inside_panel_keeps_flyout_open_when_gpui_drops_hover() {
        let mut state = CapsuleFlyoutState::default();
        assert_eq!(
            state.set_trigger_hovered(CapsuleFlyout::Speaker, true),
            (true, FlyoutSchedule::CancelClose)
        );
        assert_eq!(state.set_panel_hovered(true), FlyoutSchedule::CancelClose);
        assert_eq!(
            state.set_trigger_hovered(CapsuleFlyout::Speaker, false),
            (false, FlyoutSchedule::NoChange)
        );
        assert_eq!(state.prepare_close_timer(), None);

        // Pointer press starts interaction inside the flyout, then GPUI clears `on_hover` once
        // the slider drag becomes active.
        assert_eq!(
            state.set_panel_interacting(true),
            FlyoutSchedule::CancelClose
        );
        let stale_gen = state.close_gen;
        assert_eq!(state.set_panel_hovered(false), FlyoutSchedule::NoChange);
        assert_eq!(state.prepare_close_timer(), None);
        assert!(!state.finish_close_timer(stale_gen));
        assert_eq!(state.active, Some(CapsuleFlyout::Speaker));

        // Pointer release arms the grace timer, which is cancelled immediately when GPUI restores
        // hover on the post-drag refresh inside the panel.
        assert_eq!(
            state.set_panel_interacting(false),
            FlyoutSchedule::ScheduleClose
        );
        let release_gen = state
            .prepare_close_timer()
            .expect("release before hover restoration arms close timer");
        assert_eq!(state.set_panel_hovered(true), FlyoutSchedule::CancelClose);
        assert!(!state.finish_close_timer(release_gen));
        assert_eq!(state.active, Some(CapsuleFlyout::Speaker));
    }

    #[test]
    fn releasing_drag_outside_panel_dismisses_hover_flyout() {
        let mut state = CapsuleFlyoutState::default();
        state.set_trigger_hovered(CapsuleFlyout::Mic, true);
        state.set_panel_hovered(true);
        state.set_trigger_hovered(CapsuleFlyout::Mic, false);

        assert_eq!(
            state.set_panel_interacting(true),
            FlyoutSchedule::CancelClose
        );
        assert_eq!(state.set_panel_hovered(false), FlyoutSchedule::NoChange);
        assert_eq!(state.prepare_close_timer(), None);

        assert_eq!(
            state.set_panel_interacting(false),
            FlyoutSchedule::ScheduleClose
        );
        let close_gen = state
            .prepare_close_timer()
            .expect("releasing outside panel should schedule dismissal");
        assert!(state.finish_close_timer(close_gen));
        assert_eq!(state.active, None);
    }

    #[test]
    fn switching_flyout_or_deactivating_window_clears_interaction_guard() {
        let mut state = CapsuleFlyoutState::default();
        state.set_trigger_hovered(CapsuleFlyout::Speaker, true);
        assert_eq!(
            state.set_panel_interacting(true),
            FlyoutSchedule::CancelClose
        );

        assert_eq!(
            state.set_trigger_hovered(CapsuleFlyout::Mic, true),
            (true, FlyoutSchedule::CancelClose)
        );
        assert_eq!(
            state.set_trigger_hovered(CapsuleFlyout::Mic, false),
            (false, FlyoutSchedule::ScheduleClose)
        );

        assert_eq!(
            state.set_panel_interacting(true),
            FlyoutSchedule::CancelClose
        );
        assert_eq!(state.on_window_deactivated(), FlyoutSchedule::ScheduleClose);
        let close_gen = state
            .prepare_close_timer()
            .expect("deactivated window should allow hover flyout dismissal");
        assert!(state.finish_close_timer(close_gen));
        assert_eq!(state.active, None);

        // Click-triggered desktop audio picker stays open across window deactivation.
        state.toggle_desktop_audio();
        assert_eq!(state.on_window_deactivated(), FlyoutSchedule::NoChange);
        assert_eq!(state.prepare_close_timer(), None);
        assert_eq!(state.active, Some(CapsuleFlyout::DesktopAudio));
    }
}
