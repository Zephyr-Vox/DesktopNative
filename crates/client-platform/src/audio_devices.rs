//! OS audio input/output endpoint enumeration and hot-plug monitoring.
//!
//! Produces [`AudioDeviceEntry`] identifiers formatted compatibly with `cpal::DeviceId`
//! (e.g. `"wasapi:{...}"` on Windows, `"coreaudio:..."` on macOS, `"pulseaudio:..."` /
//! `"alsa:..."` on Linux) alongside the canonical `"default"` system endpoint entries so
//! settings and `AudioKit` share one unified device identifier space.

use crate::PlatformError;
use client_core::model::{AudioDeviceEntry, AudioDeviceKind, SYSTEM_DEFAULT_DEVICE_ID};
use client_core::runtime::EventSender;
use std::collections::HashSet;

/// Consistent snapshot of available OS audio input and output endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInventory {
    /// Available microphone / capture endpoints (always starts with `"default"`).
    pub inputs: Vec<AudioDeviceEntry>,
    /// Available speaker / playback endpoints (always starts with `"default"`).
    pub outputs: Vec<AudioDeviceEntry>,
    /// Concrete OS endpoint identifier currently selected as the system default input, if any.
    pub default_input_id: Option<String>,
    /// Concrete OS endpoint identifier currently selected as the system default output, if any.
    pub default_output_id: Option<String>,
}

impl AudioDeviceInventory {
    /// Returns the baseline fallback inventory containing only the system default entries.
    pub fn default_only() -> Self {
        Self {
            inputs: vec![system_default_input()],
            outputs: vec![system_default_output()],
            default_input_id: None,
            default_output_id: None,
        }
    }
}

impl Default for AudioDeviceInventory {
    fn default() -> Self {
        Self::default_only()
    }
}

/// Platform capability enumerating hardware/virtual audio endpoints and watching hot-plug events.
pub trait AudioDeviceEnumerator: Send + Sync + 'static {
    /// Returns `true` when real OS hardware device enumeration is active on this platform.
    fn is_supported(&self) -> bool;

    /// Returns a fresh snapshot of currently active input and output audio endpoints.
    fn list_devices(&self) -> Result<AudioDeviceInventory, PlatformError>;

    /// Starts watching for audio endpoint plug/unplug, enable/disable, or default device changes.
    fn start_watcher(
        &self,
        changes_tx: EventSender<AudioDeviceInventory>,
    ) -> Result<(), PlatformError>;

    /// Stops any background audio endpoint watcher cleanly.
    fn shutdown(&self);
}

/// Default stub [`AudioDeviceEnumerator`] returning only system default entries (for tests/fallbacks).
#[derive(Debug, Default)]
pub struct StubAudioDeviceEnumerator;

impl AudioDeviceEnumerator for StubAudioDeviceEnumerator {
    fn is_supported(&self) -> bool {
        false
    }

    fn list_devices(&self) -> Result<AudioDeviceInventory, PlatformError> {
        Ok(AudioDeviceInventory::default_only())
    }

    fn start_watcher(
        &self,
        _changes_tx: EventSender<AudioDeviceInventory>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn shutdown(&self) {}
}

/// Cross-platform `cpal`-backed [`AudioDeviceEnumerator`] providing `AudioKit`-compatible
/// enumeration on non-Windows targets (until OS-native hot-plug monitors are attached).
#[cfg(not(target_os = "windows"))]
#[derive(Debug, Default)]
pub struct CpalAudioDeviceEnumerator;

#[cfg(not(target_os = "windows"))]
impl AudioDeviceEnumerator for CpalAudioDeviceEnumerator {
    fn is_supported(&self) -> bool {
        true
    }

    fn list_devices(&self) -> Result<AudioDeviceInventory, PlatformError> {
        use cpal::traits::{DeviceTrait as _, HostTrait as _};

        let host = cpal::default_host();
        let default_input = host
            .default_input_device()
            .and_then(|dev| dev.id().ok())
            .map(|id| id.to_string());
        let default_output = host
            .default_output_device()
            .and_then(|dev| dev.id().ok())
            .map(|id| id.to_string());
        let devices = host
            .devices()
            .map_err(|err| PlatformError::Native(format!("enumerate audio devices: {err}")))?;

        let mut raw = Vec::new();
        for device in devices {
            let Ok(id) = device.id() else {
                continue;
            };
            let id = id.to_string();
            let Ok(desc) = device.description() else {
                continue;
            };
            raw.push(RawAudioEndpoint {
                is_default_input: default_input.as_deref() == Some(id.as_str()),
                is_default_output: default_output.as_deref() == Some(id.as_str()),
                is_input: desc.supports_input(),
                is_output: desc.supports_output(),
                id,
                name: desc.name().to_owned(),
            });
        }
        Ok(build_audio_device_inventory(raw))
    }

    fn start_watcher(
        &self,
        _changes_tx: EventSender<AudioDeviceInventory>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn shutdown(&self) {}
}

/// Raw enumerated audio endpoint normalized into [`AudioDeviceInventory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawAudioEndpoint {
    pub id: String,
    pub name: String,
    pub is_input: bool,
    pub is_output: bool,
    pub is_default_input: bool,
    pub is_default_output: bool,
}

/// Normalizes, deduplicates, and deterministically orders raw endpoints into an
/// [`AudioDeviceInventory`], always placing `"default"` first and current OS default hardware
/// endpoints directly beneath it.
pub(crate) fn build_audio_device_inventory(
    endpoints: impl IntoIterator<Item = RawAudioEndpoint>,
) -> AudioDeviceInventory {
    let mut input_seen = HashSet::new();
    let mut output_seen = HashSet::new();
    let mut input_items: Vec<(bool, String, AudioDeviceEntry)> = Vec::new();
    let mut output_items: Vec<(bool, String, AudioDeviceEntry)> = Vec::new();

    let mut default_input_id = None;
    let mut default_output_id = None;

    for endpoint in endpoints {
        let id = endpoint.id.trim();
        let name = endpoint.name.trim();
        if id.is_empty() || name.is_empty() || id == SYSTEM_DEFAULT_DEVICE_ID {
            continue;
        }
        let sort_name = name.to_lowercase();

        if endpoint.is_input && input_seen.insert(id.to_owned()) {
            if endpoint.is_default_input {
                default_input_id = Some(id.to_owned());
            }
            input_items.push((
                endpoint.is_default_input,
                sort_name.clone(),
                AudioDeviceEntry {
                    id: id.to_owned(),
                    kind: AudioDeviceKind::Hardware,
                    raw_name: name.to_owned(),
                },
            ));
        }

        if endpoint.is_output && output_seen.insert(id.to_owned()) {
            if endpoint.is_default_output {
                default_output_id = Some(id.to_owned());
            }
            output_items.push((
                endpoint.is_default_output,
                sort_name,
                AudioDeviceEntry {
                    id: id.to_owned(),
                    kind: AudioDeviceKind::Hardware,
                    raw_name: name.to_owned(),
                },
            ));
        }
    }

    let cmp_items = |a: &(bool, String, AudioDeviceEntry), b: &(bool, String, AudioDeviceEntry)| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.raw_name.cmp(&b.2.raw_name))
            .then_with(|| a.2.id.cmp(&b.2.id))
    };

    input_items.sort_by(cmp_items);
    output_items.sort_by(cmp_items);

    let mut inputs = Vec::with_capacity(1 + input_items.len());
    inputs.push(system_default_input());
    inputs.extend(input_items.into_iter().map(|(_, _, entry)| entry));

    let mut outputs = Vec::with_capacity(1 + output_items.len());
    outputs.push(system_default_output());
    outputs.extend(output_items.into_iter().map(|(_, _, entry)| entry));

    AudioDeviceInventory {
        inputs,
        outputs,
        default_input_id,
        default_output_id,
    }
}

fn system_default_input() -> AudioDeviceEntry {
    AudioDeviceEntry {
        id: SYSTEM_DEFAULT_DEVICE_ID.to_string(),
        kind: AudioDeviceKind::SystemDefaultInput,
        raw_name: String::new(),
    }
}

fn system_default_output() -> AudioDeviceEntry {
    AudioDeviceEntry {
        id: SYSTEM_DEFAULT_DEVICE_ID.to_string(),
        kind: AudioDeviceKind::SystemDefaultOutput,
        raw_name: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_places_system_default_then_os_default_then_sorted_hardware() {
        let inv = build_audio_device_inventory([
            RawAudioEndpoint {
                id: "wasapi:{z}".into(),
                name: "USB Mic".into(),
                is_input: true,
                is_output: false,
                is_default_input: false,
                is_default_output: false,
            },
            RawAudioEndpoint {
                id: "wasapi:{a}".into(),
                name: "Blue Yeti".into(),
                is_input: true,
                is_output: false,
                is_default_input: false,
                is_default_output: false,
            },
            RawAudioEndpoint {
                id: "wasapi:{d}".into(),
                name: "Wireless Headset Mic".into(),
                is_input: true,
                is_output: false,
                is_default_input: true,
                is_default_output: false,
            },
            // Duplicate ID ignored; blank name ignored.
            RawAudioEndpoint {
                id: "wasapi:{a}".into(),
                name: "Duplicate".into(),
                is_input: true,
                is_output: false,
                is_default_input: true,
                is_default_output: false,
            },
            RawAudioEndpoint {
                id: "wasapi:{blank}".into(),
                name: "   ".into(),
                is_input: true,
                is_output: true,
                is_default_input: false,
                is_default_output: false,
            },
            // Duplex device appears in both directions.
            RawAudioEndpoint {
                id: "pulse:duplex".into(),
                name: "Studio Interface".into(),
                is_input: true,
                is_output: true,
                is_default_input: false,
                is_default_output: true,
            },
        ]);

        let input_ids: Vec<&str> = inv.inputs.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(
            input_ids,
            vec![
                "default",
                "wasapi:{d}",
                "wasapi:{a}",
                "pulse:duplex",
                "wasapi:{z}"
            ]
        );
        assert_eq!(inv.inputs[0].kind, AudioDeviceKind::SystemDefaultInput);
        assert_eq!(inv.inputs[1].kind, AudioDeviceKind::Hardware);
        assert_eq!(inv.inputs[1].raw_name, "Wireless Headset Mic");

        let output_ids: Vec<&str> = inv.outputs.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(output_ids, vec!["default", "pulse:duplex"]);
        assert_eq!(inv.outputs[0].kind, AudioDeviceKind::SystemDefaultOutput);
        assert_eq!(inv.default_input_id.as_deref(), Some("wasapi:{d}"));
        assert_eq!(inv.default_output_id.as_deref(), Some("pulse:duplex"));
    }
}
