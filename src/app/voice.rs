//! Voice channel lifecycle, local audio controls, and dynamic device hot-plug state on [`AppStore`].

use crate::app::{AppStore, PendingOp};
use client_core::model::{
    AudioDeviceEntry, DesktopAudioSourceEntry, DesktopQuickSource, LocalAudioSettings,
    LocalUserAudio, MAX_AUDIO_VOLUME_PERCENT, SYSTEM_DEFAULT_DEVICE_ID, ServerSnapshot,
    SnowflakeId, SoundCue, VoiceConnectionStage, desktop_executable_matches,
    normalize_quick_source_executable,
};
use client_core::runtime::LocalAudioCommand;
use client_platform::{HotkeyBindings, TrayLabels, TrayState};
use gpui_kit::{Context, EntityId, Window};
use rust_i18n::t;

impl AppStore {
    /// Replaces the enumerated input device list (for AudioKit hot-plug updates) and falls back
    /// to [`SYSTEM_DEFAULT_DEVICE_ID`] if the previously selected hardware device vanished.
    pub fn set_input_devices(&mut self, devices: Vec<AudioDeviceEntry>, cx: &mut Context<Self>) {
        if self.input_devices == devices {
            return;
        }
        self.input_devices = devices;
        if !self
            .input_devices
            .iter()
            .any(|dev| dev.id == self.local_audio.input_device)
        {
            self.local_audio.input_device = SYSTEM_DEFAULT_DEVICE_ID.to_string();
            self.runtime
                .send_audio_command(LocalAudioCommand::UpdateAudioSettings(
                    self.local_audio.clone(),
                ));
            self.persist_settings();
        }
        cx.notify();
    }

    /// Replaces the enumerated output device list (for AudioKit hot-plug updates) and falls back
    /// to [`SYSTEM_DEFAULT_DEVICE_ID`] if the previously selected hardware device vanished.
    pub fn set_output_devices(&mut self, devices: Vec<AudioDeviceEntry>, cx: &mut Context<Self>) {
        if self.output_devices == devices {
            return;
        }
        self.output_devices = devices;
        if !self
            .output_devices
            .iter()
            .any(|dev| dev.id == self.local_audio.output_device)
        {
            self.local_audio.output_device = SYSTEM_DEFAULT_DEVICE_ID.to_string();
            self.runtime
                .send_audio_command(LocalAudioCommand::UpdateAudioSettings(
                    self.local_audio.clone(),
                ));
            self.persist_settings();
        }
        cx.notify();
    }

    /// Replaces the running OS application window list used by the desktop audio capture submenu.
    pub fn set_running_audio_windows(
        &mut self,
        windows: Vec<DesktopAudioSourceEntry>,
        cx: &mut Context<Self>,
    ) {
        if self.running_audio_windows == windows {
            return;
        }
        self.running_audio_windows = windows;
        if let Some(active) = self.local_audio.desktop_source.as_deref() {
            let exists_primary = self
                .desktop_audio_sources
                .iter()
                .any(|src| src.id == active);
            let exists_window = self
                .running_audio_windows
                .iter()
                .any(|src| src.id == active);
            if !exists_primary && !exists_window {
                self.local_audio.desktop_source = None;
                self.local_audio.local_desktop_audio_sharing = false;
                self.runtime
                    .send_audio_command(LocalAudioCommand::StopDesktopAudio);
            }
        }
        cx.notify();
    }

    /// Returns `true` when the local user is currently in a voice channel and muted for voice
    /// (`MuteKind::Voice`) by server moderation.
    pub fn is_self_server_muted_voice(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snap| snap.is_self_server_muted_voice())
    }

    /// Returns `true` when the local user is currently in a voice channel and muted for desktop
    /// audio (`MuteKind::DesktopAudio`) by server moderation.
    pub fn is_self_server_muted_desktop(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snap| snap.is_self_server_muted_desktop())
    }

    /// Toggles local microphone mute via the 4-state voice mute matrix (opening the mic
    /// automatically undeafens speakers) and forwards the updated audio state to the runtime.
    pub fn toggle_local_mic(&mut self, cx: &mut Context<Self>) {
        if self.is_self_server_muted_voice() {
            return;
        }
        self.local_audio.mute_state = self.local_audio.mute_state.toggle_mic();
        if self.local_audio.is_mic_muted() {
            self.clear_ptt_active_silent();
        }
        self.runtime
            .send_audio_command(LocalAudioCommand::UpdateAudioSettings(
                self.local_audio.clone(),
            ));
        self.persist_settings();
        self.sync_tray_voice_state();
        if self.local_audio.is_mic_muted() {
            self.play_cue(SoundCue::MicMute);
        } else {
            self.play_cue(SoundCue::MicUnmute);
        }
        cx.notify();
    }

    /// Toggles local speaker deafen via the 4-state voice mute matrix (deafening saves the prior
    /// mic state and undeafening restores it) and forwards the updated state to the runtime.
    pub fn toggle_local_deafen(&mut self, cx: &mut Context<Self>) {
        self.local_audio.mute_state = self.local_audio.mute_state.toggle_deafen();
        if self.local_audio.is_mic_muted() {
            self.clear_ptt_active_silent();
        }
        self.runtime
            .send_audio_command(LocalAudioCommand::UpdateAudioSettings(
                self.local_audio.clone(),
            ));
        self.persist_settings();
        self.sync_tray_voice_state();
        if self.local_audio.is_deafened() {
            self.play_cue(SoundCue::SpeakerDeafen);
        } else {
            self.play_cue(SoundCue::SpeakerUndeafen);
        }
        cx.notify();
    }

    // Dispatches a local UI sound cue through the runtime's unified audio output stream.
    pub(super) fn play_cue(&self, cue: SoundCue) {
        if !self.ui_sounds_enabled {
            return;
        }
        // Keep audio completely silent while speaker-deafened (except the explicit deafen toggle cue itself).
        if self.local_audio.is_deafened() && cue != SoundCue::SpeakerDeafen {
            return;
        }
        if self.local_audio.output_volume <= 0.1 {
            return;
        }
        self.runtime
            .send_audio_command(LocalAudioCommand::PlaySoundCue(cue));
    }

    // Pushes current local voice status, active server name, and localized labels to the tray host.
    pub(super) fn sync_tray_voice_state(&self) {
        let connected_server = self.active_server().map(|srv| srv.display_name.clone());
        let in_voice = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id())
            .is_some();
        self.window_host.sync_tray_state(&TrayState {
            connected_server,
            in_voice,
            muted: self.local_audio.is_mic_muted(),
            deafened: self.local_audio.is_deafened(),
            labels: TrayLabels {
                open_window: t!("app.tray.open_window").to_string(),
                mute_mic: t!("app.tray.mute_mic").to_string(),
                deafen_speaker: t!("app.tray.deafen_speaker").to_string(),
                quit: t!("app.tray.quit").to_string(),
                in_voice: t!("app.tray.in_voice").to_string(),
                muted: t!("app.tray.muted").to_string(),
                deafened: t!("app.tray.deafened").to_string(),
            },
        });
    }

    // Pushes configured PTT, mute, and deafen shortcut expressions to the desktop hotkey host.
    pub(super) fn sync_hotkey_bindings(&self) {
        self.window_host.sync_hotkey_bindings(&HotkeyBindings {
            ptt: self.local_audio.ptt_hotkey.clone(),
            mute: self.local_audio.mute_hotkey.clone(),
            deafen: self.local_audio.deafen_hotkey.clone(),
        });
    }

    /// Coordinates exclusive hotkey recording ownership so global shortcuts stay suspended while
    /// a recorder captures input, even across focus handoffs between multiple shortcut fields.
    pub fn set_hotkey_capture_active(
        &mut self,
        recorder_id: EntityId,
        active: bool,
        cx: &mut Context<Self>,
    ) {
        if active {
            self.active_hotkey_recorder = Some(recorder_id);
            self.window_host.set_hotkeys_suspended(true);
            if self.clear_ptt_active_silent() {
                cx.notify();
            }
        } else if self.active_hotkey_recorder == Some(recorder_id) {
            self.active_hotkey_recorder = None;
            self.window_host.set_hotkeys_suspended(false);
        }
    }

    /// Starts or switches local desktop audio capture (UDP stream type 2) to `source`.
    pub fn start_local_desktop_audio(&mut self, source: impl Into<String>, cx: &mut Context<Self>) {
        if self.is_self_server_muted_desktop() {
            return;
        }
        let source_id = source.into();
        self.local_audio.desktop_source = Some(source_id.clone());
        self.local_audio.local_desktop_audio_sharing = true;
        self.runtime
            .send_audio_command(LocalAudioCommand::StartDesktopAudio { source_id });
        cx.notify();
    }

    /// Stops local desktop audio capture and clears the active source selection.
    pub fn stop_local_desktop_audio(&mut self, cx: &mut Context<Self>) {
        self.local_audio.desktop_source = None;
        self.local_audio.local_desktop_audio_sharing = false;
        self.runtime
            .send_audio_command(LocalAudioCommand::StopDesktopAudio);
        cx.notify();
    }

    /// Updates client-local audio preferences and forwards them immediately to the runtime.
    pub fn update_local_audio(
        &mut self,
        f: impl FnOnce(&mut LocalAudioSettings),
        cx: &mut Context<Self>,
    ) {
        let prev_input_mode = self.local_audio.input_mode;
        let prev_hotkeys = (
            self.local_audio.ptt_hotkey.clone(),
            self.local_audio.mute_hotkey.clone(),
            self.local_audio.deafen_hotkey.clone(),
        );
        f(&mut self.local_audio);
        let ptt_binding_changed = self.local_audio.ptt_hotkey != prev_hotkeys.0;
        let input_mode_changed = self.local_audio.input_mode != prev_input_mode;
        if input_mode_changed || ptt_binding_changed || self.local_audio.is_mic_muted() {
            self.clear_ptt_active_silent();
        }
        if (
            &self.local_audio.ptt_hotkey,
            &self.local_audio.mute_hotkey,
            &self.local_audio.deafen_hotkey,
        ) != (&prev_hotkeys.0, &prev_hotkeys.1, &prev_hotkeys.2)
        {
            self.sync_hotkey_bindings();
        }
        self.runtime
            .send_audio_command(LocalAudioCommand::UpdateAudioSettings(
                self.local_audio.clone(),
            ));
        self.persist_settings();
        cx.notify();
    }

    /// Enables or disables a curated common software entry in the primary desktop audio menu,
    /// preserving canonical catalog ordering.
    pub fn set_desktop_quick_source_enabled(
        &mut self,
        preset: DesktopQuickSource,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let exe = normalize_quick_source_executable(&preset.executable);
        if exe.is_empty() {
            return;
        }
        let currently_enabled = self
            .local_audio
            .desktop_quick_sources
            .iter()
            .any(|item| desktop_executable_matches(&item.executable, &exe));
        if currently_enabled == enabled {
            return;
        }
        self.update_local_audio(
            |a| {
                if enabled {
                    let catalog = DesktopQuickSource::catalog_presets();
                    let mut existing = std::mem::take(&mut a.desktop_quick_sources);
                    existing.push(DesktopQuickSource {
                        executable: exe.clone(),
                        label: preset.label.clone(),
                        kind: preset.kind,
                    });
                    let mut ordered = Vec::with_capacity(existing.len());
                    for entry in catalog {
                        if let Some(pos) = existing.iter().position(|item| {
                            desktop_executable_matches(&item.executable, &entry.executable)
                        }) {
                            ordered.push(existing.remove(pos));
                        }
                    }
                    ordered.extend(existing);
                    a.desktop_quick_sources = ordered;
                } else {
                    a.desktop_quick_sources
                        .retain(|item| !desktop_executable_matches(&item.executable, &exe));
                }
            },
            cx,
        );
    }

    /// Restores the default primary desktop audio software preset list.
    pub fn reset_desktop_quick_sources(&mut self, cx: &mut Context<Self>) {
        let defaults = DesktopQuickSource::default_presets();
        if self.local_audio.desktop_quick_sources == defaults {
            return;
        }
        self.update_local_audio(|a| a.desktop_quick_sources = defaults, cx);
    }

    /// Adjusts local per-user audio mix settings for `user_id` on the active server and forwards
    /// them to the runtime.
    pub fn update_user_audio(
        &mut self,
        user_id: SnowflakeId,
        f: impl FnOnce(&mut LocalUserAudio),
        cx: &mut Context<Self>,
    ) {
        let server_id = self.active_server_id.clone();
        let mut updated = self.user_audio(user_id);
        f(&mut updated);
        updated.mic_volume = updated.mic_volume.clamp(0.0, MAX_AUDIO_VOLUME_PERCENT);
        updated.desktop_volume = updated.desktop_volume.clamp(0.0, MAX_AUDIO_VOLUME_PERCENT);

        if updated == LocalUserAudio::default() {
            if let Some(server_map) = self.user_audio.get_mut(&server_id) {
                server_map.remove(&user_id);
                if server_map.is_empty() {
                    self.user_audio.remove(&server_id);
                }
            }
        } else {
            self.user_audio
                .entry(server_id.clone())
                .or_default()
                .insert(user_id, updated);
        }

        self.runtime
            .send_audio_command(LocalAudioCommand::UpdateUserAudio {
                server_id,
                user_id,
                audio: updated,
            });
        self.persist_settings();
        cx.notify();
    }

    /// Joins, moves to, or takes over a voice channel asynchronously via the active runtime.
    ///
    /// Plays [`SoundCue::ChannelJoin`] once the control-plane join succeeds and any post-join
    /// UDP path validation (`VoicePathValidatingChanged`) finishes.
    pub fn join_voice_channel(
        &mut self,
        channel_id: SnowflakeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_joining_voice() || self.is_pending(&PendingOp::VoiceLeave) {
            return;
        }
        let already_local = self
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.local_voice_channel_id() == Some(channel_id));
        if already_local {
            self.select_channel(Some(channel_id), cx);
            return;
        }

        let prev_channel = self
            .snapshot
            .as_ref()
            .and_then(|snap| ServerSnapshot::local_voice_channel_id(snap));
        let server_id = self.active_server_id.clone();
        let runtime = self.runtime.clone();
        self.voice_exit_cue.clear_suppression();

        self.run_rpc_op(
            PendingOp::VoiceJoin(channel_id),
            window,
            cx,
            async move { runtime.join_voice_channel(server_id, channel_id).await },
            move |this, _val, _window, cx| {
                this.select_channel(Some(channel_id), cx);
                if prev_channel != Some(channel_id) {
                    if this.local_voice_validating {
                        this.pending_join_cue_channel = Some(channel_id);
                    } else {
                        this.pending_join_cue_channel = None;
                        this.play_cue(SoundCue::ChannelJoin);
                    }
                }
                this.sync_tray_voice_state();
            },
        );
    }

    /// Leaves the currently held voice channel and returns to Community Overview when the
    /// departed channel was the one focused on the main stage.
    pub fn leave_voice_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_joining_voice() {
            return;
        }
        let server_id = self.active_server_id.clone();
        let left_channel_id = self
            .snapshot
            .as_ref()
            .and_then(|snap| ServerSnapshot::local_voice_channel_id(snap));
        let runtime = self.runtime.clone();

        self.run_rpc_op(
            PendingOp::VoiceLeave,
            window,
            cx,
            async move { runtime.leave_voice_channel(server_id).await },
            move |this, _val, _window, _cx| {
                let current_local = this
                    .snapshot
                    .as_ref()
                    .and_then(|snap| ServerSnapshot::local_voice_channel_id(snap));
                let should_play_leave_cue = this
                    .voice_exit_cue
                    .on_manual_leave_ok(left_channel_id, current_local);
                this.local_voice_validating = false;
                this.pending_join_cue_channel = None;
                this.local_audio.local_desktop_audio_sharing = false;
                this.local_audio.desktop_source = None;
                this.runtime
                    .send_audio_command(LocalAudioCommand::StopDesktopAudio);
                if left_channel_id.is_some() && this.selected_channel_id == left_channel_id {
                    this.selected_channel_id = None;
                }
                this.sync_tray_voice_state();
                if should_play_leave_cue {
                    this.play_cue(SoundCue::ChannelLeave);
                }
            },
        );
    }
}

/// Tracks whether the active server's local voice session reached [`VoiceConnectionStage::Connected`]
/// so involuntary voice exits (server kick, voice drop, session takeover, or revocation) play
/// [`SoundCue::ChannelLeave`] once, while failed pre-connect joins and manual leaves never double-play.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct VoiceExitCueTracker {
    connected_channel: Option<SnowflakeId>,
    suppress_next_exit_for: Option<SnowflakeId>,
}

impl VoiceExitCueTracker {
    /// Initializes tracker state from an existing server snapshot.
    pub(super) fn from_snapshot(snapshot: Option<&ServerSnapshot>) -> Self {
        let connected_channel = snapshot.and_then(|snap| {
            (snap.voice_stage == VoiceConnectionStage::Connected)
                .then(|| snap.local_voice_channel_id())
                .flatten()
        });
        Self {
            connected_channel,
            suppress_next_exit_for: None,
        }
    }

    /// Clears all tracked voice exit state across server switches or session resets.
    pub(super) fn reset(&mut self) {
        self.connected_channel = None;
        self.suppress_next_exit_for = None;
    }

    /// Clears any pending manual-leave suppression when starting a new join attempt.
    pub(super) fn clear_suppression(&mut self) {
        self.suppress_next_exit_for = None;
    }

    /// Records a completed user-initiated leave and returns `true` when the leave chime should play.
    ///
    /// If the cached snapshot still reports `left_channel` as held locally (i.e. `SnapshotUpdated`
    /// has not been applied yet), remembers `left_channel` to suppress the upcoming snapshot exit.
    pub(super) fn on_manual_leave_ok(
        &mut self,
        left_channel: Option<SnowflakeId>,
        current_local_channel: Option<SnowflakeId>,
    ) -> bool {
        self.connected_channel = None;
        let Some(left) = left_channel else {
            self.suppress_next_exit_for = None;
            return false;
        };
        if current_local_channel == Some(left) {
            self.suppress_next_exit_for = Some(left);
        } else {
            self.suppress_next_exit_for = None;
        }
        true
    }

    /// Reconciles one `SnapshotUpdated` transition and returns `true` when an involuntary exit
    /// from an established voice session should play [`SoundCue::ChannelLeave`].
    pub(super) fn on_snapshot_updated(
        &mut self,
        next_local_channel: Option<SnowflakeId>,
        next_stage: VoiceConnectionStage,
        intentional_exit_pending: bool,
    ) -> bool {
        if let Some(channel_id) = next_local_channel {
            if next_stage == VoiceConnectionStage::Connected {
                self.connected_channel = Some(channel_id);
                if self.suppress_next_exit_for != Some(channel_id) {
                    self.suppress_next_exit_for = None;
                }
            }
            return false;
        }

        let exited_connected = self.connected_channel.take();
        let suppressed = self.suppress_next_exit_for.take();
        if intentional_exit_pending {
            return false;
        }
        match exited_connected {
            Some(channel_id) => suppressed != Some(channel_id),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::VoiceExitCueTracker;
    use client_core::model::{SnowflakeId, VoiceConnectionStage};

    const CH_A: SnowflakeId = SnowflakeId(101);
    const CH_B: SnowflakeId = SnowflakeId(202);

    #[test]
    fn involuntary_exit_after_connected_plays_leave_cue_once() {
        let mut tracker = VoiceExitCueTracker::default();
        assert!(!tracker.on_snapshot_updated(
            Some(CH_A),
            VoiceConnectionStage::ValidatingPath,
            false
        ));
        assert!(!tracker.on_snapshot_updated(Some(CH_A), VoiceConnectionStage::Connected, false));
        // Even if transport transiently degrades before authority clears, leaving still chimes once.
        assert!(!tracker.on_snapshot_updated(
            Some(CH_A),
            VoiceConnectionStage::ValidatingPath,
            false
        ));
        assert!(tracker.on_snapshot_updated(None, VoiceConnectionStage::Disconnected, false));
        assert!(!tracker.on_snapshot_updated(None, VoiceConnectionStage::Disconnected, false));
    }

    #[test]
    fn failed_pre_connect_join_never_plays_leave_cue() {
        let mut tracker = VoiceExitCueTracker::default();
        assert!(!tracker.on_snapshot_updated(
            Some(CH_A),
            VoiceConnectionStage::ValidatingPath,
            false
        ));
        assert!(!tracker.on_snapshot_updated(None, VoiceConnectionStage::Disconnected, false));
    }

    #[test]
    fn manual_leave_plays_once_when_snapshot_arrives_before_rpc_completion() {
        let mut tracker = VoiceExitCueTracker::default();
        assert!(!tracker.on_snapshot_updated(Some(CH_A), VoiceConnectionStage::Connected, false));
        // SnapshotUpdated clears voice while PendingOp::VoiceLeave is still in flight.
        assert!(!tracker.on_snapshot_updated(None, VoiceConnectionStage::Disconnected, true));
        // RPC on_ok then fires once and does not arm a stale suppression.
        assert!(tracker.on_manual_leave_ok(Some(CH_A), None));
        assert!(!tracker.on_snapshot_updated(None, VoiceConnectionStage::Disconnected, false));
    }

    #[test]
    fn manual_leave_plays_once_when_rpc_completes_before_snapshot_update() {
        let mut tracker = VoiceExitCueTracker::default();
        assert!(!tracker.on_snapshot_updated(Some(CH_A), VoiceConnectionStage::Connected, false));
        // RPC on_ok fires while snapshot still shows CH_A locally.
        assert!(tracker.on_manual_leave_ok(Some(CH_A), Some(CH_A)));
        // Even an interleaved buffered Connected snapshot before None must not double-chime.
        assert!(!tracker.on_snapshot_updated(Some(CH_A), VoiceConnectionStage::Connected, false));
        assert!(!tracker.on_snapshot_updated(None, VoiceConnectionStage::Disconnected, false));
    }

    #[test]
    fn rejoin_after_manual_leave_clears_suppression_and_chimes_on_later_drop() {
        let mut tracker = VoiceExitCueTracker::default();
        assert!(!tracker.on_snapshot_updated(Some(CH_A), VoiceConnectionStage::Connected, false));
        assert!(tracker.on_manual_leave_ok(Some(CH_A), Some(CH_A)));
        tracker.clear_suppression();
        assert!(!tracker.on_snapshot_updated(Some(CH_A), VoiceConnectionStage::Connected, false));
        assert!(tracker.on_snapshot_updated(None, VoiceConnectionStage::Disconnected, false));
    }

    #[test]
    fn channel_switch_does_not_play_leave_cue() {
        let mut tracker = VoiceExitCueTracker::default();
        assert!(!tracker.on_snapshot_updated(Some(CH_A), VoiceConnectionStage::Connected, false));
        assert!(!tracker.on_snapshot_updated(Some(CH_B), VoiceConnectionStage::Connected, false));
    }
}
