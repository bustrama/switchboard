//! Per-app volume: list the apps that have an audio session, change their volume, and remember it.
//!
//! "Remember" means: the saved level is applied once whenever an app gets a *new* audio session
//! (so a chat app's voice-message player always starts at your level). It is never re-applied
//! afterwards, so changing the volume elsewhere (Windows' mixer, the app itself) is not fought.

use std::{
    collections::{BTreeMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use serde::Serialize;

use crate::{engine::Shared, silence};

/// True while the hold key has other apps ducked; remembered levels are not applied meanwhile.
pub static HOLDING: AtomicBool = AtomicBool::new(false);

#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct AppVol {
    pub exe: String,
    pub name: String,
    pub volume: u8,
    pub muted: bool,
    pub active: bool,
    pub remembered: bool,
}

fn pretty(exe: &str) -> String {
    let stem = exe.strip_suffix(".exe").unwrap_or(exe);
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Apps with a playback session, sounding ones first.
pub fn list(saved: &BTreeMap<String, u8>) -> Vec<AppVol> {
    let me = std::process::id();
    let mut out: Vec<AppVol> = Vec::new();
    for s in silence::sessions(true) {
        if s.pid == 0 || s.pid == me {
            continue;
        }
        let Some(exe) = silence::process_name(s.pid) else { continue };
        let vol = unsafe { s.vol.GetMasterVolume() }.unwrap_or(1.0);
        let muted = unsafe { s.vol.GetMute() }.map(|m| m.as_bool()).unwrap_or(false);
        if let Some(e) = out.iter_mut().find(|a| a.exe == exe) {
            e.active |= s.active;
            continue;
        }
        out.push(AppVol {
            name: pretty(&exe),
            remembered: saved.contains_key(&exe),
            exe,
            volume: (vol * 100.0).round() as u8,
            muted,
            active: s.active,
        });
    }
    out.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

pub fn set_volume(exe: &str, pct: u8) {
    let v = (pct.min(100) as f32) / 100.0;
    for s in silence::sessions(true) {
        if silence::process_name(s.pid).as_deref() == Some(exe) {
            let _ = unsafe { s.vol.SetMasterVolume(v, std::ptr::null()) };
        }
    }
}

pub fn set_mute(exe: &str, mute: bool) {
    for s in silence::sessions(true) {
        if silence::process_name(s.pid).as_deref() == Some(exe) {
            let _ = unsafe { s.vol.SetMute(mute, std::ptr::null()) };
        }
    }
}

/// Background thread: apply remembered levels to sessions as they appear.
pub fn spawn(cfg: Shared) {
    std::thread::spawn(move || {
        crate::devices::init_com();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        loop {
            std::thread::sleep(Duration::from_millis(700));
            if HOLDING.load(Ordering::Relaxed) {
                continue;
            }
            let saved = cfg.lock().unwrap().app_volumes.clone();
            if saved.is_empty() {
                seen.clear();
                continue;
            }
            let me = std::process::id();
            let mut now: HashSet<(String, String)> = HashSet::new();
            for s in silence::sessions(true) {
                if s.pid == 0 || s.pid == me {
                    continue;
                }
                let key = (s.endpoint_id.clone(), s.instance_id.clone());
                now.insert(key.clone());
                if seen.contains(&key) {
                    continue;
                }
                if let Some(exe) = silence::process_name(s.pid) {
                    if let Some(p) = saved.get(&exe) {
                        let _ = unsafe { s.vol.SetMasterVolume(f32::from(*p) / 100.0, std::ptr::null()) };
                        crate::log::line(format!("mixer: {exe} set to {p}%"));
                    }
                }
            }
            seen = now;
        }
    });
}
