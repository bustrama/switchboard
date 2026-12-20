//! Optional tone correction through Equalizer APO: writes `switchboard.txt` into its config folder
//! with one `Device:` section per microphone that has a correction curve.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::config::DeviceEntry;

/// Boost (dB) per band that brings the Razer Seiren V3 Mini close to the HyperX Cloud III
/// (measured with both microphones side by side). Editable per microphone in config.toml.
pub const DEFAULT_CURVE: &str =
    "GraphicEQ: 63 0; 125 0; 250 2; 500 2; 630 6; 800 10; 1000 11; 1250 10; 1600 9; 2000 8; 2500 9; 3150 7; 4000 7; 5000 6; 6300 6; 8000 3; 10000 0; 16000 0";

static LAST: Mutex<Option<String>> = Mutex::new(None);

fn dir() -> Option<PathBuf> {
    let root = std::env::var_os("ProgramFiles")?;
    let d = PathBuf::from(root).join("EqualizerAPO").join("config");
    d.is_dir().then_some(d)
}

/// Text between the last pair of parentheses: "Microphone (Razer Seiren V3 Mini)" -> "Razer Seiren V3 Mini".
fn short_name(name: &str) -> &str {
    match (name.rfind('('), name.rfind(')')) {
        (Some(a), Some(b)) if b > a => &name[a + 1..b],
        _ => name,
    }
}

/// Keeps `switchboard.txt` in step with the microphones' correction settings. Cheap to call often.
pub fn sync(devices: &[DeviceEntry]) {
    let mut text = String::from("# Written by Switchboard. Edit the curves in config.toml, not here.\n");
    let source = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Switchboard").join("rnnoise_mono.dll")).filter(|p| p.is_file());
    // The audio service runs Equalizer APO as another account that cannot read this user's profile,
    // so the plugin has to live next to the Equalizer APO configuration, which it can read.
    let plugin = match (&source, dir()) {
        (Some(src), Some(d)) => {
            let target = d.join("switchboard_rnnoise_mono.dll");
            let same = std::fs::metadata(&target).ok().map(|m| m.len()) == std::fs::metadata(src).ok().map(|m| m.len());
            if !same {
                if let Err(err) = std::fs::copy(src, &target) {
                    crate::log::line(format!("copying the noise filter next to Equalizer APO failed: {err}"));
                }
            }
            Some(target).filter(|t| t.is_file())
        }
        _ => None,
    };
    for e in devices {
        let curve = e.tone_eq.as_deref().map(str::trim).filter(|c| !c.is_empty());
        let nr = e.noise_reduction && plugin.is_some();
        if e.noise_reduction && plugin.is_none() {
            crate::log::line("noise reduction is on but rnnoise_mono.dll is missing from %APPDATA%\\Switchboard");
        }
        if curve.is_none() && !nr {
            continue;
        }
        // Noise filter first (it works best on the untouched signal), then tone, then the level trim.
        text.push_str(&format!("Device: {}\n", short_name(&e.name)));
        if nr {
            if let Some(p) = &plugin {
                text.push_str(&format!("VSTPlugin: Library \"{}\"\n", p.display()));
            }
        }
        if let Some(c) = curve {
            text.push_str(&format!("{c}\nPreamp: -5 dB\n"));
        }
        text.push('\n');
    }
    let mut last = LAST.lock().unwrap();
    if last.as_deref() == Some(text.as_str()) {
        return;
    }
    let Some(dir) = dir() else {
        if last.is_none() && text.contains("Device:") {
            crate::log::line("Equalizer APO config folder not found; tone correction skipped");
        }
        *last = Some(text);
        return;
    };
    let result = (|| -> std::io::Result<()> {
        std::fs::write(dir.join("switchboard.txt"), &text)?;
        let main = dir.join("config.txt");
        let cur = std::fs::read_to_string(&main).unwrap_or_default();
        if !cur.contains("switchboard.txt") {
            let bak = dir.join("config.txt.before-switchboard");
            if !bak.exists() {
                std::fs::write(&bak, &cur)?;
            }
            // The stock config only holds a -6 dB preamp and an example; replace it, otherwise keep user lines.
            let stock = cur.contains("Include: example.txt") && cur.lines().count() <= 4;
            let new = if stock { "Include: switchboard.txt\n".to_string() } else { format!("{}\nInclude: switchboard.txt\n", cur.trim_end()) };
            std::fs::write(&main, new)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => crate::log::line("Equalizer APO tone correction file updated"),
        Err(e) => crate::log::line(format!("Equalizer APO config write failed: {e}")),
    }
    *last = Some(text);
}
