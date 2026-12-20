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
    /// Short name chosen by the user, shown when Config::name_style is custom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Keep this microphone's Windows input volume at this percentage (evens out mics that record at different levels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_volume: Option<u8>,
    /// Equalizer APO `GraphicEQ:` line applied to this microphone (tone correction).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_eq: Option<String>,
    /// Run this microphone through the RNNoise noise filter (Equalizer APO VST plugin).
    #[serde(default, skip_serializing_if = "is_false")]
    pub noise_reduction: bool,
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

    /// How microphone names are shown: "full", "brand", "model" or "custom".
    pub name_style: String,
    /// Remembered per-app volume (percent), keyed by lower-case executable name.
    pub app_volumes: std::collections::BTreeMap<String, u8>,
    /// Remembered per-app volume for each playback device (endpoint id -> exe -> percent).
    pub device_volumes: std::collections::BTreeMap<String, std::collections::BTreeMap<String, u8>>,

    /// Move the sound output to the headset when it turns on, and back when it turns off.
    pub output_follow: bool,
    /// Where sound goes when the headset is off (playback endpoint id). None = what was in use
    /// before the headset took over.
    pub output_fallback_id: Option<String>,
    /// The playback device that was in use before the headset took over (remembered across runs).
    pub output_last_id: Option<String>,
    /// Key pressed (and held) while the hold key is down, for apps with their own push-to-mute
    /// keybind (Discord): F13..F24, or empty for none.
    pub mute_key: String,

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
            name_style: "full".into(),
            app_volumes: Default::default(),
            device_volumes: Default::default(),
            output_follow: false,
            output_fallback_id: None,
            output_last_id: None,
            mute_key: String::new(),
            widget_enabled: true,
            silence_enabled: false,
            hold_key: "RightCtrl".into(),
            silence_exempt: vec!["claude.exe".into()],
            silence_all_sessions: false,
            duck_enabled: true,
            duck_percent: 60,
            duck_exempt: vec!["discord.exe".into()],
            feedback_enabled: true,
            feedback_volume: 30,
        }
    }
}

/// "Microphone (Razer Seiren V3 Mini)" -> "Razer Seiren V3 Mini".
pub fn inner_name(n: &str) -> &str {
    n.rfind('(').and_then(|i| n[i + 1..].strip_suffix(')')).unwrap_or(n)
}

/// The name to show for a microphone, following the user's chosen style.
pub fn display_name(full: &str, alias: Option<&str>, style: &str) -> String {
    let inner = inner_name(full).trim();
    let (brand, model) = match inner.split_once(' ') {
        Some((b, m)) => (b, m.trim()),
        None => (inner, inner),
    };
    match style {
        "brand" => brand.to_string(),
        "model" => model.to_string(),
        "custom" => match alias.map(str::trim).filter(|a| !a.is_empty()) {
            Some(a) => a.to_string(),
            None => model.to_string(),
        },
        _ => inner.to_string(),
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
    /// Remembered levels that apply on one playback device: its own, over the old device-independent ones.
    pub fn volumes_for(&self, device: &str) -> std::collections::BTreeMap<String, u8> {
        let mut m = self.app_volumes.clone();
        if let Some(d) = self.device_volumes.get(device) {
            m.extend(d.iter().map(|(k, v)| (k.clone(), *v)));
        }
        m
    }

    pub fn load() -> Self {
        match std::fs::read_to_string(path()) {
            Ok(text) => {
                let mut c: Self = toml::from_str(&text).unwrap_or_else(|e| {
                    crate::log::line(format!("config.toml is invalid ({e}); using defaults"));
                    Self::default()
                });
                // Helper processes are not apps; a level saved for one would hit every web-view app.
                c.app_volumes.remove("msedgewebview2.exe");
                // The Claude desktop app's dictation must never be muted by the hold key.
                if !c.silence_exempt.iter().any(|x| x.eq_ignore_ascii_case("claude.exe")) {
                    c.silence_exempt.push("claude.exe".into());
                }
                c
            }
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
