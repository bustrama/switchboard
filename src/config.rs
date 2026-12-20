//! Persistent settings, stored as TOML in `%APPDATA%\Switchboard\config.toml`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceEntry {
    /// Windows endpoint id (stable across reboots).
    pub id: String,
    /// Last known friendly name, for display.
    pub name: String,
    /// Name a power detector reported for this microphone's headset. Learned automatically the
    /// first time the headset is seen powered on; afterwards "not reported" means "switched off".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_name: Option<String>,
    /// Which detector reported `power_name` ("hid", "headsetcontrol" or "batteryhub"). Only that
    /// detector is trusted for this microphone afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_source: Option<String>,
    /// Treat a stream of exact digital silence from this microphone as "muted" (for hardware mute
    /// buttons that Windows does not report). Needs a quiet background capture stream.
    #[serde(default, skip_serializing_if = "is_false")]
    pub detect_silence_mute: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Master switch for automatic default-microphone switching.
    pub auto_switch: bool,
    /// How often device state is polled, in milliseconds.
    pub poll_ms: u64,
    /// Optional explicit path to `headsetcontrol.exe` (used for wireless-headset power detection).
    pub headsetcontrol_path: Option<String>,
    /// Priority list, best first.
    pub devices: Vec<DeviceEntry>,

    /// Show the active microphone as a pill next to the notification area.
    pub widget_enabled: bool,

    /// While the hold key is down, mute the microphone for the apps that are already using it.
    pub silence_enabled: bool,
    /// The hold key: "RightCtrl", "LeftCtrl", "RightAlt", "RightShift", "CapsLock" or "F13".."F24".
    pub hold_key: String,
    /// Process names (e.g. "claude.exe") that are never muted, even if they were capturing.
    pub silence_exempt: Vec<String>,
    /// Also mute apps that were not capturing when the key went down. Off by default so the app
    /// you are dictating into keeps hearing you.
    pub silence_all_sessions: bool,

    /// Lower other apps' sound while the hold key is down.
    pub duck_enabled: bool,
    /// How much to lower it, in percent (60 = down to 40 % of its current volume).
    pub duck_percent: u8,
    /// Process names whose sound is never lowered (voice chat, usually).
    pub duck_exempt: Vec<String>,

    /// Play a soft sound when the active microphone is muted or unmuted.
    pub feedback_enabled: bool,
    /// Volume of that sound, 0..100.
    pub feedback_volume: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auto_switch: true,
            poll_ms: 500,
            headsetcontrol_path: None,
            devices: Vec::new(),
            widget_enabled: true,
            silence_enabled: true,
            hold_key: "RightCtrl".into(),
            silence_exempt: Vec::new(),
            silence_all_sessions: false,
            duck_enabled: true,
            duck_percent: 60,
            duck_exempt: vec!["discord.exe".into()],
            feedback_enabled: true,
            feedback_volume: 30,
        }
    }
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Switchboard")
}

fn path() -> PathBuf {
    dir().join("config.toml")
}

impl Config {
    pub fn load() -> Self {
        match std::fs::read_to_string(path()) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                crate::log::line(format!("config.toml is invalid ({e}); using defaults"));
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(dir());
        match toml::to_string_pretty(self) {
            Ok(text) => {
                // Write to a temp file first so a crash never leaves a half-written config.
                let tmp = dir().join("config.toml.tmp");
                if std::fs::write(&tmp, text).is_ok() {
                    if let Err(e) = std::fs::rename(&tmp, path()) {
                        crate::log::line(format!("cannot write config: {e}"));
                    }
                }
            }
            Err(e) => crate::log::line(format!("cannot serialise config: {e}")),
        }
    }
}
