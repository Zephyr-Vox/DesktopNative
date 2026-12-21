//! Voice channel lifecycle, local audio controls, and dynamic device hot-plug state on [`AppStore`].

use crate::app::{AppStore, PendingOp};
use crate::logging;
use client_core::model::{
    AudioDeviceEntry, DesktopAudioSourceEntry, DesktopQuickSource, LocalAiNoiseSuppressionMode,
    LocalAudioSettings, LocalUserAudio, MAX_AUDIO_VOLUME_PERCENT, RecordingSettings,
    RecordingStatus, RecordingStorageStats, SYSTEM_DEFAULT_DEVICE_ID, ServerSnapshot, SnowflakeId,
    SoundCue, VoiceConnectionStage, desktop_executable_matches, normalize_quick_source_executable,
};
use client_core::runtime::LocalAudioCommand;
use client_platform::{HotkeyBindings, TrayLabels, TrayState};
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::{Context, EntityId, PathPromptOptions, Window};
use rust_i18n::t;
use std::collections::BTreeSet;
use std::path::PathBuf;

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
        if !self.desktop_audio_supported || self.is_self_server_muted_desktop() {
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
        // AI noise suppression is temporarily disabled; force Off without overriding standard NS.
        // self.local_audio.enforce_noise_suppression_exclusivity();
        self.local_audio.ai_noise_suppression = LocalAiNoiseSuppressionMode::Off;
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
        self.voice_cues.clear_suppression();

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
        let target_server_id = server_id.clone();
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
                let should_play_leave_cue = this.voice_cues.on_manual_leave_ok(
                    &target_server_id,
                    left_channel_id,
                    current_local,
                );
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

    // -----------------------------------------------------------------------
    // Local Voice Channel Recording State & Actions
    // -----------------------------------------------------------------------

    /// Returns persisted device-local recording settings.
    pub fn recording_settings(&self) -> &RecordingSettings {
        &self.recording
    }

    /// Returns live recorder status (idle, pre-recording buffer, or active recording timer).
    pub fn recording_status(&self) -> &RecordingStatus {
        &self.recording_status
    }

    /// Returns cached disk usage statistics for app-managed `.opus` recordings.
    pub fn recording_storage_stats(&self) -> RecordingStorageStats {
        self.recording_stats
    }

    /// Returns the default client-local recordings directory (`data_dir/recordings`).
    pub fn default_recordings_dir(&self) -> &str {
        &self.default_recordings_dir
    }

    /// Returns the currently active save directory (custom path or default `data_dir/recordings`).
    pub fn effective_recordings_dir(&self) -> &str {
        self.recording
            .save_dir
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.default_recordings_dir)
    }

    /// Returns `true` when the currently held local voice channel has auto-record enabled.
    pub fn is_auto_record_current_channel(&self) -> bool {
        let Some(channel_id) = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id())
        else {
            return false;
        };
        self.recording
            .is_auto_record_channel(&self.active_server_id, channel_id)
    }

    /// Toggles local voice channel recording on or off for the currently held voice channel.
    pub fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording_status.is_recording() {
            self.runtime
                .send_audio_command(LocalAudioCommand::StopRecording);
            cx.notify();
            return;
        }
        let Some(channel_id) = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id())
        else {
            return;
        };
        let server_id = self.active_server_id.clone();
        self.runtime
            .send_audio_command(LocalAudioCommand::StartRecording {
                server_id,
                channel_id,
            });
        cx.notify();
    }

    /// Mutates device-local recording settings, pushes them to the recorder worker, and persists.
    pub fn update_recording_settings(
        &mut self,
        f: impl FnOnce(&mut RecordingSettings),
        cx: &mut Context<Self>,
    ) {
        let prev_dir = self.recording.save_dir.clone();
        f(&mut self.recording);
        self.recording.sanitize();
        self.runtime
            .send_audio_command(LocalAudioCommand::UpdateRecordingSettings(
                self.recording.clone(),
            ));
        self.persist_settings();
        if self.recording.save_dir != prev_dir {
            self.refresh_recording_stats(cx);
        }
        cx.notify();
    }

    /// Toggles automatic recording on entering the currently held voice channel.
    pub fn set_auto_record_current_channel(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(channel_id) = self
            .snapshot
            .as_ref()
            .and_then(|snap| snap.local_voice_channel_id())
        else {
            return;
        };
        let server_id = self.active_server_id.clone();
        self.update_recording_settings(
            |rec| rec.set_auto_record_channel(&server_id, channel_id, enabled),
            cx,
        );
    }

    /// Refreshes cached disk usage statistics for the active recordings directory in the background.
    pub fn refresh_recording_stats(&mut self, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        cx.spawn(async move |weak, cx| {
            let Ok(stats) = runtime.recording_storage_stats().await else {
                return;
            };
            let _ = weak.update(cx, |this, cx| {
                if this.recording_stats != stats {
                    this.recording_stats = stats;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Opens a native OS folder picker to choose a custom recording save directory.
    pub fn pick_recordings_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("app.personal_settings.rec_choose_folder").into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => {
                    let msg = err.to_string();
                    let _ = weak.update_in(cx, |_this, window, cx| {
                        window.push_notification(Notification::error(msg), cx);
                    });
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let selected = path.to_string_lossy().into_owned();
            let _ = weak.update(cx, |this, cx| {
                this.update_recording_settings(|rec| rec.save_dir = Some(selected), cx);
            });
        })
        .detach();
    }

    /// Resets the recording save directory back to the default `data_dir/recordings`.
    pub fn reset_recordings_folder(&mut self, cx: &mut Context<Self>) {
        if self.recording.save_dir.is_some() {
            self.update_recording_settings(|rec| rec.save_dir = None, cx);
        }
    }

    /// Opens the active recordings directory in the OS file manager on a background thread.
    pub fn open_recordings_folder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.effective_recordings_dir().trim().to_owned();
        if raw.is_empty() {
            window.push_notification(
                Notification::error(t!("app.personal_settings.rec_dir_unavailable").to_string()),
                cx,
            );
            return;
        }
        let dir = PathBuf::from(raw);
        cx.spawn_in(window, async move |weak, cx| {
            let open_dir = dir.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    std::fs::create_dir_all(&open_dir)
                        .map_err(|err| format!("create recordings directory: {err}"))?;
                    client_platform::open_path(&open_dir).map_err(|err| err.to_string())
                })
                .await;
            if let Err(err) = result {
                tracing::warn!(
                    target: "desktop_native::recording",
                    path = %dir.display(),
                    %err,
                    "failed to open recordings directory"
                );
                let _ = weak.update_in(cx, |_this, window, cx| {
                    window.push_notification(
                        Notification::error(
                            t!("app.personal_settings.rec_dir_unavailable").to_string(),
                        ),
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    /// Deletes all app-managed `.opus` recording files (excluding any active recording) on a
    /// background worker and updates displayed storage stats.
    pub fn clear_recordings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_pending(&PendingOp::ClearRecordings) {
            return;
        }
        self.in_flight.insert(PendingOp::ClearRecordings);
        cx.notify();
        if window.has_active_dialog(cx) {
            window.refresh();
        }

        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let result = runtime.clear_recordings().await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.in_flight.remove(&PendingOp::ClearRecordings);
                match result {
                    Ok(report) => {
                        this.recording_stats = report.remaining;
                        window.close_dialog(cx);
                        let size = logging::format_bytes(report.freed_bytes);
                        window.push_notification(
                            Notification::success(
                                t!(
                                    "app.personal_settings.rec_clear_success",
                                    count = report.deleted_files,
                                    size = size
                                )
                                .to_string(),
                            ),
                            cx,
                        );
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(
                                t!(
                                    "app.personal_settings.rec_clear_failed",
                                    error = crate::app::error_message(&err)
                                )
                                .to_string(),
                            ),
                            cx,
                        );
                    }
                }
                cx.notify();
                if window.has_active_dialog(cx) {
                    window.refresh();
                }
            });
        })
        .detach();
    }
}

/// Result of reconciling one `SnapshotUpdated` event against the active local voice session.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::app) struct VoiceCueOutcome {
    /// Sound cues to play in order (same-channel peer joins/leaves or involuntary local exit).
    pub(in crate::app) cues: Vec<SoundCue>,
    /// `true` when the previously established local voice session exited on this update.
    pub(in crate::app) local_session_exited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedVoiceSession {
    server_id: String,
    channel_id: SnowflakeId,
    remote_peers: BTreeSet<SnowflakeId>,
}

/// Tracks the established local voice session and its same-channel remote peer roster across all
/// connected servers so both involuntary local exits and remote peer joins/leaves play
/// [`SoundCue::ChannelJoin`] / [`SoundCue::ChannelLeave`] without spurious chimes on initial join,
/// channel switch, server browsing, or failed pre-connect handshakes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::app) struct VoiceCueTracker {
    tracked: Option<TrackedVoiceSession>,
    suppress_next_exit_for: Option<(String, SnowflakeId)>,
}

impl VoiceCueTracker {
    /// Seeds baseline tracking from an already-connected initial server snapshot on startup.
    pub(in crate::app) fn seed_from_snapshot(
        &mut self,
        server_id: &str,
        snapshot: &ServerSnapshot,
    ) {
        if snapshot.voice_stage != VoiceConnectionStage::Connected {
            return;
        }
        let Some(channel_id) = snapshot.local_voice_channel_id() else {
            return;
        };
        self.tracked = Some(TrackedVoiceSession {
            server_id: server_id.to_owned(),
            channel_id,
            remote_peers: remote_peers_in_channel(snapshot, channel_id),
        });
        self.suppress_next_exit_for = None;
    }

    /// Clears all tracked voice state across a full debug fixture reset.
    pub(in crate::app) fn reset(&mut self) {
        self.tracked = None;
        self.suppress_next_exit_for = None;
    }

    /// Clears tracked state owned by `server_id` when that server's session resets or signs out.
    pub(in crate::app) fn clear_server(&mut self, server_id: &str) {
        if self
            .tracked
            .as_ref()
            .is_some_and(|session| session.server_id == server_id)
        {
            self.tracked = None;
        }
        if self
            .suppress_next_exit_for
            .as_ref()
            .is_some_and(|(sid, _)| sid == server_id)
        {
            self.suppress_next_exit_for = None;
        }
    }

    /// Clears any pending manual-leave suppression when starting a new join attempt.
    pub(in crate::app) fn clear_suppression(&mut self) {
        self.suppress_next_exit_for = None;
    }

    /// Records a completed user-initiated leave and returns `true` when the leave chime should play.
    ///
    /// If the cached snapshot still reports `left_channel` as held locally (i.e. `SnapshotUpdated`
    /// has not been applied yet), remembers `(server_id, left_channel)` to suppress the upcoming
    /// snapshot exit so `ChannelLeave` is never double-played.
    pub(in crate::app) fn on_manual_leave_ok(
        &mut self,
        server_id: &str,
        left_channel: Option<SnowflakeId>,
        current_local_channel: Option<SnowflakeId>,
    ) -> bool {
        if self
            .tracked
            .as_ref()
            .is_some_and(|session| session.server_id == server_id)
        {
            self.tracked = None;
        }
        let Some(left) = left_channel else {
            self.suppress_next_exit_for = None;
            return false;
        };
        if current_local_channel == Some(left) {
            self.suppress_next_exit_for = Some((server_id.to_owned(), left));
        } else {
            self.suppress_next_exit_for = None;
        }
        true
    }

    /// Reconciles one `SnapshotUpdated` event for `server_id` and returns any sound cues to play.
    pub(in crate::app) fn on_snapshot_updated(
        &mut self,
        server_id: &str,
        snapshot: Option<&ServerSnapshot>,
        intentional_exit_pending: bool,
    ) -> VoiceCueOutcome {
        let next_local_channel = snapshot.and_then(|snap| snap.local_voice_channel_id());
        let next_stage = snapshot
            .map(|snap| snap.voice_stage)
            .unwrap_or(VoiceConnectionStage::Disconnected);

        if let Some(channel_id) = next_local_channel {
            let next_peers = snapshot
                .map(|snap| remote_peers_in_channel(snap, channel_id))
                .unwrap_or_default();
            return self.reconcile_in_voice(server_id, channel_id, next_stage, next_peers);
        }

        self.reconcile_exited_voice(server_id, intentional_exit_pending)
    }

    fn reconcile_in_voice(
        &mut self,
        server_id: &str,
        channel_id: SnowflakeId,
        next_stage: VoiceConnectionStage,
        next_peers: BTreeSet<SnowflakeId>,
    ) -> VoiceCueOutcome {
        let suppressed_same_channel = self
            .suppress_next_exit_for
            .as_ref()
            .is_some_and(|(sid, ch)| sid == server_id && *ch == channel_id);
        if suppressed_same_channel {
            return VoiceCueOutcome::default();
        }

        if let Some(tracked) = &mut self.tracked
            && tracked.server_id == server_id
            && tracked.channel_id == channel_id
        {
            let mut cues = Vec::new();
            if next_peers
                .iter()
                .any(|peer| !tracked.remote_peers.contains(peer))
            {
                cues.push(SoundCue::ChannelJoin);
            }
            if tracked
                .remote_peers
                .iter()
                .any(|peer| !next_peers.contains(peer))
            {
                cues.push(SoundCue::ChannelLeave);
            }
            tracked.remote_peers = next_peers;
            return VoiceCueOutcome {
                cues,
                local_session_exited: false,
            };
        }

        if next_stage == VoiceConnectionStage::Connected {
            self.suppress_next_exit_for = None;
            self.tracked = Some(TrackedVoiceSession {
                server_id: server_id.to_owned(),
                channel_id,
                remote_peers: next_peers,
            });
        }
        VoiceCueOutcome::default()
    }

    fn reconcile_exited_voice(
        &mut self,
        server_id: &str,
        intentional_exit_pending: bool,
    ) -> VoiceCueOutcome {
        let exited_tracked = if self
            .tracked
            .as_ref()
            .is_some_and(|session| session.server_id == server_id)
        {
            self.tracked.take()
        } else {
            None
        };
        let suppressed_channel = if self
            .suppress_next_exit_for
            .as_ref()
            .is_some_and(|(sid, _)| sid == server_id)
        {
            self.suppress_next_exit_for.take().map(|(_, ch)| ch)
        } else {
            None
        };

        let Some(session) = exited_tracked else {
            return VoiceCueOutcome::default();
        };
        let mut cues = Vec::new();
        if !intentional_exit_pending && suppressed_channel != Some(session.channel_id) {
            cues.push(SoundCue::ChannelLeave);
        }
        VoiceCueOutcome {
            cues,
            local_session_exited: true,
        }
    }
}

fn remote_peers_in_channel(
    snapshot: &ServerSnapshot,
    channel_id: SnowflakeId,
) -> BTreeSet<SnowflakeId> {
    let self_id = snapshot.self_state.id;
    snapshot
        .voice_memberships
        .iter()
        .filter(|member| member.channel_id == channel_id && member.user_id != self_id)
        .map(|member| member.user_id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::VoiceCueTracker;
    use client_core::model::{
        SelfState, ServerSnapshot, SnowflakeId, SoundCue, UserPresence, VoiceAuthority,
        VoiceConnectionStage, VoiceMembership, VoiceStats,
    };
    use std::collections::{BTreeMap, BTreeSet};

    const SRV_A: &str = "srv-a";
    const SRV_B: &str = "srv-b";
    const SELF_ID: SnowflakeId = SnowflakeId(1);
    const ALICE: SnowflakeId = SnowflakeId(2);
    const BOB: SnowflakeId = SnowflakeId(3);
    const CH_A: SnowflakeId = SnowflakeId(101);
    const CH_B: SnowflakeId = SnowflakeId(202);

    fn voice_snapshot(
        local_channel: Option<SnowflakeId>,
        stage: VoiceConnectionStage,
        memberships: &[(SnowflakeId, SnowflakeId)],
    ) -> ServerSnapshot {
        let voice_authority = local_channel.map(|channel_id| VoiceAuthority {
            channel_id,
            voice_session_id: "00112233445566778899aabbccddeeff".to_owned(),
            generation: 1,
            encrypted: true,
            device_id: "dev-local".to_owned(),
            detached: false,
            control_connection_id: "ctrl-local".to_owned(),
        });
        ServerSnapshot {
            server_id: "default".to_owned(),
            server_name: "Test".to_owned(),
            server_icon: None,
            server_icon_hash: None,
            server_entity_version: 1,
            server_etag: "\"server:default:1\"".to_owned(),
            server_version: "0.0.1".to_owned(),
            local_control_connection_id: "ctrl-local".to_owned(),
            local_device_id: "dev-local".to_owned(),
            self_state: SelfState {
                id: SELF_ID,
                username: "self".to_owned(),
                nickname: "Self".to_owned(),
                avatar: None,
                avatar_hash: None,
                auth_source: client_core::model::AuthSource::Local,
                presence: UserPresence::default(),
                server_role_keys: Vec::new(),
                server_permissions: BTreeSet::new(),
                scoped_permissions: BTreeMap::new(),
                active_mutes: Vec::new(),
                voice_authority,
            },
            users: Vec::new(),
            roles: Vec::new(),
            groups: Vec::new(),
            channels: Vec::new(),
            voice_memberships: memberships
                .iter()
                .map(|&(channel_id, user_id)| VoiceMembership {
                    channel_id,
                    user_id,
                    joined_at: 1,
                    muted: false,
                    deafened: false,
                })
                .collect(),
            voice_stats: VoiceStats::default(),
            voice_stage: stage,
            speaking_users: BTreeSet::new(),
            desktop_audio_users: BTreeSet::new(),
        }
    }

    #[test]
    fn peer_joins_and_leaves_in_same_channel_play_cues_without_initial_spam() {
        let mut tracker = VoiceCueTracker::default();
        // Joining an occupied channel (Alice already inside) must not chime for Alice.
        let validating = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::ValidatingPath,
            &[(CH_A, SELF_ID), (CH_A, ALICE)],
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&validating), false)
                .cues
                .is_empty()
        );
        let connected = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID), (CH_A, ALICE)],
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&connected), false)
                .cues
                .is_empty()
        );

        // Bob joins CH_A -> plays ChannelJoin once.
        let bob_joined = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID), (CH_A, ALICE), (CH_A, BOB)],
        );
        assert_eq!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&bob_joined), false)
                .cues,
            vec![SoundCue::ChannelJoin]
        );

        // Unrelated snapshot update (no membership change) -> silent.
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&bob_joined), false)
                .cues
                .is_empty()
        );

        // Alice moves to CH_B (leaves CH_A) -> plays ChannelLeave once.
        let alice_moved = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID), (CH_A, BOB), (CH_B, ALICE)],
        );
        assert_eq!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&alice_moved), false)
                .cues,
            vec![SoundCue::ChannelLeave]
        );

        // Alice leaving unrelated CH_B -> silent.
        let alice_left_other = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID), (CH_A, BOB)],
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&alice_left_other), false)
                .cues
                .is_empty()
        );
    }

    #[test]
    fn peer_activity_in_other_channels_or_while_disconnected_stays_silent() {
        let mut tracker = VoiceCueTracker::default();
        let snap1 = voice_snapshot(None, VoiceConnectionStage::Disconnected, &[(CH_A, ALICE)]);
        let snap2 = voice_snapshot(
            None,
            VoiceConnectionStage::Disconnected,
            &[(CH_A, ALICE), (CH_A, BOB)],
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&snap1), false)
                .cues
                .is_empty()
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&snap2), false)
                .cues
                .is_empty()
        );
    }

    #[test]
    fn background_server_snapshots_preserve_and_emit_active_voice_peer_cues() {
        let mut tracker = VoiceCueTracker::default();
        let srv_a_connected = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID)],
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&srv_a_connected), false)
                .cues
                .is_empty()
        );

        // Browsing SRV_B receives non-voice snapshots for SRV_B; must not clear SRV_A voice tracking.
        let srv_b_idle = voice_snapshot(None, VoiceConnectionStage::Disconnected, &[]);
        assert!(
            tracker
                .on_snapshot_updated(SRV_B, Some(&srv_b_idle), false)
                .cues
                .is_empty()
        );

        // Alice joins SRV_A CH_A while user is browsing SRV_B -> still plays ChannelJoin.
        let srv_a_peer_joined = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID), (CH_A, ALICE)],
        );
        assert_eq!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&srv_a_peer_joined), false)
                .cues,
            vec![SoundCue::ChannelJoin]
        );
    }

    #[test]
    fn involuntary_exit_after_connected_plays_leave_cue_once() {
        let mut tracker = VoiceCueTracker::default();
        let validating = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::ValidatingPath,
            &[(CH_A, SELF_ID)],
        );
        let connected = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID), (CH_A, ALICE)],
        );
        let degraded = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::ValidatingPath,
            &[(CH_A, SELF_ID), (CH_A, ALICE)],
        );
        let exited = voice_snapshot(None, VoiceConnectionStage::Disconnected, &[(CH_A, ALICE)]);

        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&validating), false)
                .cues
                .is_empty()
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&connected), false)
                .cues
                .is_empty()
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&degraded), false)
                .cues
                .is_empty()
        );
        let outcome = tracker.on_snapshot_updated(SRV_A, Some(&exited), false);
        assert!(outcome.local_session_exited);
        assert_eq!(outcome.cues, vec![SoundCue::ChannelLeave]);
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&exited), false)
                .cues
                .is_empty()
        );
    }

    #[test]
    fn failed_pre_connect_join_never_plays_leave_cue() {
        let mut tracker = VoiceCueTracker::default();
        let validating = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::ValidatingPath,
            &[(CH_A, SELF_ID)],
        );
        let exited = voice_snapshot(None, VoiceConnectionStage::Disconnected, &[]);
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&validating), false)
                .cues
                .is_empty()
        );
        let outcome = tracker.on_snapshot_updated(SRV_A, Some(&exited), false);
        assert!(!outcome.local_session_exited);
        assert!(outcome.cues.is_empty());
    }

    #[test]
    fn manual_leave_plays_once_when_snapshot_arrives_before_rpc_completion() {
        let mut tracker = VoiceCueTracker::default();
        let connected = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID), (CH_A, ALICE)],
        );
        let exited = voice_snapshot(None, VoiceConnectionStage::Disconnected, &[(CH_A, ALICE)]);

        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&connected), false)
                .cues
                .is_empty()
        );
        // SnapshotUpdated clears voice while PendingOp::VoiceLeave is still in flight.
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&exited), true)
                .cues
                .is_empty()
        );
        // RPC on_ok then fires once and does not arm a stale suppression.
        assert!(tracker.on_manual_leave_ok(SRV_A, Some(CH_A), None));
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&exited), false)
                .cues
                .is_empty()
        );
    }

    #[test]
    fn manual_leave_plays_once_when_rpc_completes_before_snapshot_update() {
        let mut tracker = VoiceCueTracker::default();
        let connected = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID), (CH_A, ALICE)],
        );
        let exited = voice_snapshot(None, VoiceConnectionStage::Disconnected, &[(CH_A, ALICE)]);

        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&connected), false)
                .cues
                .is_empty()
        );
        // RPC on_ok fires while snapshot still shows CH_A locally.
        assert!(tracker.on_manual_leave_ok(SRV_A, Some(CH_A), Some(CH_A)));
        // Even an interleaved buffered Connected snapshot before None must not double-chime.
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&connected), false)
                .cues
                .is_empty()
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&exited), false)
                .cues
                .is_empty()
        );
    }

    #[test]
    fn rejoin_after_manual_leave_clears_suppression_and_chimes_on_later_drop() {
        let mut tracker = VoiceCueTracker::default();
        let connected = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID)],
        );
        let exited = voice_snapshot(None, VoiceConnectionStage::Disconnected, &[]);

        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&connected), false)
                .cues
                .is_empty()
        );
        assert!(tracker.on_manual_leave_ok(SRV_A, Some(CH_A), Some(CH_A)));
        tracker.clear_suppression();
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&connected), false)
                .cues
                .is_empty()
        );
        assert_eq!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&exited), false)
                .cues,
            vec![SoundCue::ChannelLeave]
        );
    }

    #[test]
    fn channel_switch_rebaselines_peers_without_leave_or_join_spam() {
        let mut tracker = VoiceCueTracker::default();
        let ch_a = voice_snapshot(
            Some(CH_A),
            VoiceConnectionStage::Connected,
            &[(CH_A, SELF_ID), (CH_A, ALICE)],
        );
        let ch_b = voice_snapshot(
            Some(CH_B),
            VoiceConnectionStage::Connected,
            &[(CH_A, ALICE), (CH_B, SELF_ID), (CH_B, BOB)],
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&ch_a), false)
                .cues
                .is_empty()
        );
        assert!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&ch_b), false)
                .cues
                .is_empty()
        );
        // Subsequent join in CH_B now chimes normally.
        let ch_b_alice_joined = voice_snapshot(
            Some(CH_B),
            VoiceConnectionStage::Connected,
            &[(CH_B, SELF_ID), (CH_B, BOB), (CH_B, ALICE)],
        );
        assert_eq!(
            tracker
                .on_snapshot_updated(SRV_A, Some(&ch_b_alice_joined), false)
                .cues,
            vec![SoundCue::ChannelJoin]
        );
    }
}
