//! Persistent settings, stored as TOML in `%APPDATA%\Switchboard\config.toml`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceEntry {
    /// Windows endpoint id (stable across reboots).
    pub id: String,
    /// Last known friendly name, for display.
    pub name: String,
    /// Name reported by HeadsetControl for this microphone's headset. Learned automatically the
    /// first time the headset is seen powered on; afterwards "not reported" means "switched off".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_name: Option<String>,
    /// Which detector reported `power_name` ("hid", "headsetcontrol" or "batteryhub"). Only that
    /// detector is trusted for this microphone afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_source: Option<String>,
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
}

impl Default for Config {
    fn default() -> Self {
        Self { auto_switch: true, poll_ms: 500, headsetcontrol_path: None, devices: Vec::new() }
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
                eprintln!("config.toml is invalid ({e}); using defaults");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(dir());
        match toml::to_string_pretty(self) {
            Ok(text) => {
                if let Err(e) = std::fs::write(path(), text) {
                    eprintln!("cannot write config: {e}");
                }
            }
            Err(e) => eprintln!("cannot serialise config: {e}"),
        }
    }
}
