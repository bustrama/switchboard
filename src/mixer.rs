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

/// Parent process id, via a process snapshot.
fn parent_of(pid: u32) -> Option<u32> {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                if e.th32ProcessID == pid {
                    found = Some(e.th32ParentProcessID);
                    break;
                }
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

/// The app a session belongs to. Web-view apps play sound from a helper `msedgewebview2.exe`;
/// the name the user knows is the app that launched it.
pub fn app_name(pid: u32) -> Option<String> {
    let mut p = pid;
    for _ in 0..4 {
        let n = silence::process_name(p)?;
        if n != "msedgewebview2.exe" {
            return Some(n);
        }
        p = parent_of(p).filter(|&q| q != 0)?;
    }
    None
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
pub fn list(saved: &BTreeMap<String, u8>, device: &str) -> Vec<AppVol> {
    let me = std::process::id();
    let mut out: Vec<AppVol> = Vec::new();
    for s in silence::sessions(true) {
        if s.pid == 0 || s.pid == me || (!device.is_empty() && s.endpoint_id != device) {
            continue;
        }
        let Some(exe) = app_name(s.pid) else { continue };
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

pub fn set_volume(exe: &str, pct: u8, device: &str) {
    let v = (pct.min(100) as f32) / 100.0;
    for s in silence::sessions(true) {
        if (device.is_empty() || s.endpoint_id == device) && app_name(s.pid).as_deref() == Some(exe) {
            let _ = unsafe { s.vol.SetMasterVolume(v, std::ptr::null()) };
        }
    }
}

pub fn set_mute(exe: &str, mute: bool, device: &str) {
    for s in silence::sessions(true) {
        if (device.is_empty() || s.endpoint_id == device) && app_name(s.pid).as_deref() == Some(exe) {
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
            let conf = cfg.lock().unwrap().clone();
            if conf.app_volumes.is_empty() && conf.device_volumes.values().all(|d| d.is_empty()) {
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
                if let Some(exe) = app_name(s.pid) {
                    let level = conf.device_volumes.get(&s.endpoint_id).and_then(|d| d.get(&exe)).or_else(|| conf.app_volumes.get(&exe));
                    if let Some(p) = level {
                        let _ = unsafe { s.vol.SetMasterVolume(f32::from(*p) / 100.0, std::ptr::null()) };
                        crate::log::line(format!("mixer: {exe} set to {p}%"));
                    }
                }
            }
            seen = now;
        }
    });
}
