// SPDX-License-Identifier: AGPL-3.0-only
//! Local audio endpoints and the playback buffer used when opening a desktop.
//! Each computer still controls whether either direction is allowed.
use std::fmt;

use ironrdp_rdpsnd_native::{AudioDeviceInfo, Direction, list_devices};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Settings {
    pub input: Option<String>,
    pub output: Option<String>,
    pub buffer: Buffer,
}

impl Settings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Buffer {
    #[default]
    Short,
    Balanced,
    Long,
}

impl Buffer {
    pub const ALL: [Self; 3] = [Self::Short, Self::Balanced, Self::Long];

    pub fn milliseconds(self) -> u16 {
        match self {
            Self::Short => 50,
            Self::Balanced => 100,
            Self::Long => 200,
        }
    }
}

impl fmt::Display for Buffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Short => "Low delay",
            Self::Balanced => "Balanced",
            Self::Long => "Extra buffering",
        };
        write!(f, "{name} ({} ms)", self.milliseconds())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Devices {
    pub inputs: Vec<AudioDeviceInfo>,
    pub outputs: Vec<AudioDeviceInfo>,
}

impl Devices {
    pub fn discover() -> Self {
        Self {
            inputs: list_devices(Direction::Input),
            outputs: list_devices(Direction::Output),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: Option<String>,
    label: String,
}

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

/// Keep the ID separate from the label. An unplugged microphone must never
/// silently select a different recording device.
pub fn choices(devices: &[AudioDeviceInfo], id: Option<&str>) -> (Vec<Choice>, Choice) {
    let mut options = vec![Choice {
        id: None,
        label: "System default".into(),
    }];
    for device in devices {
        if options.iter().any(|option| option.id.as_ref() == Some(&device.id)) {
            continue;
        }
        let label = if device.name.is_empty() {
            &device.id
        } else {
            &device.name
        };
        let label = if devices.iter().any(|d| d.name == device.name && d.id != device.id) {
            format!("{label} ({})", device.id)
        } else {
            label.clone()
        };
        options.push(Choice {
            id: Some(device.id.clone()),
            label,
        });
    }
    let selected = options
        .iter()
        .find(|option| option.id.as_deref() == id)
        .cloned()
        .unwrap_or_else(|| Choice {
            id: id.map(str::to_owned),
            label: "Selected device unavailable".into(),
        });
    (options, selected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Message};
    use crate::backend::Demo;
    use crate::library::{Preferences, Profile};

    #[test]
    fn device_selection_survives_duplicate_names_and_unplugging() {
        let devices = ["alsa:mic1", "alsa:mic2"].map(|id| AudioDeviceInfo {
            id: id.into(),
            name: "USB microphone".into(),
            is_default: id.ends_with('1'),
        });
        let saved = Some(devices[1].id.clone());
        let (options, selected) = choices(&devices, saved.as_deref());
        assert_eq!(options[0].id, None);
        assert_ne!(options[1].label, options[2].label);
        assert_eq!(selected, options[2]);
        let (options, selected) = choices(&[], saved.as_deref());
        assert_eq!(options.len(), 1);
        assert_eq!(selected.id, saved);
        assert!(selected.label.contains("unavailable"));
    }

    #[test]
    fn audio_preferences_are_optional_and_never_grant_capture_to_a_computer() {
        let old = serde_json::json!({"dark": false, "layout": "simple"});
        let saved: Preferences = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(&saved).unwrap(), old);
        assert_eq!(saved.audio.buffer.milliseconds(), 50);

        let mut backend = Demo::default();
        backend
            .library
            .upsert(Profile {
                name: "Desktop".into(),
                username: "user".into(),
                address: "desktop.test".into(),
                ..Profile::draft()
            })
            .unwrap();
        let (mut app, _) = App::new(Box::new(backend));
        let _ = app.update(Message::AudioOutput(Some("alsa:speakers".into())));
        let _ = app.update(Message::AudioInput(Some("alsa:microphone".into())));
        let _ = app.update(Message::AudioBuffer(super::Buffer::Balanced));
        assert!(!app.library.computers[0].microphone);
        let json = serde_json::to_string(&app.library.preferences).unwrap();
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.audio.input.as_deref(), Some("alsa:microphone"));
        assert_eq!(restored.audio.output.as_deref(), Some("alsa:speakers"));
        assert_eq!(restored.audio.buffer.milliseconds(), 100);
    }
}
