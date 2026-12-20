//! "Hold a key to talk privately": while the hold key is down, apps that are already capturing
//! the microphone (a Discord call, say) get silence, and other apps' sound is lowered. The app
//! that *starts* capturing after the key goes down (your dictation tool) is left alone.
//!
//! Everything is done per audio session (`ISimpleAudioVolume`), never on the device, so the
//! dictation tool keeps hearing the microphone. State is written to disk while active so that a
//! crash can never leave Discord muted or the music ducked: `restore_leftovers()` runs at start.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::CloseHandle,
        Media::Audio::{
            AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl, IAudioSessionControl2,
            IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
            eCapture, eRender,
        },
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance},
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, PROCESS_NAME_WIN32},
        },
    },
    core::{Interface, PWSTR},
};

use crate::config::Config;

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    /// (endpoint id, session instance id)
    muted: Vec<(String, String)>,
    /// (endpoint id, session instance id, original master volume)
    ducked: Vec<(String, String, f32)>,
}

/// Set when muting a capture session turned out to mute the whole microphone (seen with some
/// drivers). The feature then switches itself off, because it would silence the app you dictate into.
pub static UNSUPPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn default_capture_muted() -> bool {
    use windows::Win32::Media::Audio::{Endpoints::IAudioEndpointVolume, eConsole};
    unsafe {
        let Ok(en) = enumerator() else { return false };
        let Ok(dev) = en.GetDefaultAudioEndpoint(eCapture, eConsole) else { return false };
        let Ok(v) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) else { return false };
        v.GetMute().map(|m| m.as_bool()).unwrap_or(false)
    }
}

fn state_path() -> PathBuf {
    crate::config::dir().join("active-hold.json")
}

struct Held {
    vol: ISimpleAudioVolume,
    key: (String, String),
    original: f32,
}

/// What is currently muted/ducked, owned by the worker thread that created it.
#[derive(Default)]
pub struct Silencer {
    muted: Vec<Held>,
    ducked: Vec<Held>,
    active: bool,
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Lower-case executable name of a process id ("discord.exe"), if it can be read.
pub(crate) fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(|s| s.to_lowercase())
    }
}

pub(crate) struct Session {
    pub endpoint_id: String,
    pub instance_id: String,
    pub pid: u32,
    pub active: bool,
    pub vol: ISimpleAudioVolume,
}

/// All audio sessions on the active endpoints of one flow (capture or render).
pub(crate) fn sessions(render: bool) -> Vec<Session> {
    let mut out = Vec::new();
    let Ok(en) = enumerator() else { return out };
    let flow = if render { eRender } else { eCapture };
    let Ok(coll) = (unsafe { en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }) else { return out };
    let count = unsafe { coll.GetCount() }.unwrap_or(0);
    for i in 0..count {
        let Ok(dev) = (unsafe { coll.Item(i) }) else { continue };
        collect_sessions(&dev, &mut out);
    }
    out
}

fn collect_sessions(dev: &IMMDevice, out: &mut Vec<Session>) {
    unsafe {
        let Ok(endpoint_id) = dev.GetId().map(|p| p.to_string().unwrap_or_default()) else { return };
        let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return };
        let Ok(list) = mgr.GetSessionEnumerator() else { return };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(ctl): Result<IAudioSessionControl, _> = list.GetSession(i) else { continue };
            let Ok(c2) = ctl.cast::<IAudioSessionControl2>() else { continue };
            let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
            let pid = c2.GetProcessId().unwrap_or(0);
            let instance_id = c2.GetSessionInstanceIdentifier().ok().and_then(|p| p.to_string().ok()).unwrap_or_default();
            let active = ctl.GetState().map(|s| s == AudioSessionStateActive).unwrap_or(false);
            out.push(Session { endpoint_id: endpoint_id.clone(), instance_id, pid, active, vol });
        }
    }
}

fn listed(list: &[String], name: &Option<String>) -> bool {
    name.as_ref().is_some_and(|n| list.iter().any(|x| x.eq_ignore_ascii_case(n)))
}

impl Silencer {
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// The hold key went down.
    pub fn begin(&mut self, cfg: &Config) {
        if self.active {
            return;
        }
        crate::mixer::HOLDING.store(true, std::sync::atomic::Ordering::Relaxed);
        self.active = true;
        let me = std::process::id();
        if cfg.silence_enabled && !UNSUPPORTED.load(std::sync::atomic::Ordering::Relaxed) {
            let was_muted = default_capture_muted();
            for s in sessions(false) {
                let name = process_name(s.pid);
                if s.pid == me || s.pid == 0 || listed(&cfg.silence_exempt, &name) {
                    continue;
                }
                // Only apps that were already capturing: the dictation app starts later.
                if !(s.active || cfg.silence_all_sessions) {
                    continue;
                }
                let original = unsafe { s.vol.GetMute() }.map(|m| if m.as_bool() { 1.0 } else { 0.0 }).unwrap_or(0.0);
                if original == 1.0 {
                    continue; // already muted by the user: leave it alone, and do not unmute it later
                }
                if unsafe { s.vol.SetMute(true, std::ptr::null()) }.is_ok() {
                    crate::log::line(format!("hold: muted capture of {}", name.as_deref().unwrap_or("?")));
                    self.muted.push(Held { vol: s.vol, key: (s.endpoint_id, s.instance_id), original });
                }
            }
            if !self.muted.is_empty() && !was_muted {
                std::thread::sleep(std::time::Duration::from_millis(120));
                if default_capture_muted() {
                    for h in self.muted.drain(..) {
                        let _ = unsafe { h.vol.SetMute(false, std::ptr::null()) };
                    }
                    UNSUPPORTED.store(true, std::sync::atomic::Ordering::Relaxed);
                    crate::log::line("hold: muting one app's capture muted the whole microphone on this system; feature switched off");
                }
            }
        }
        if cfg.duck_enabled {
            self.duck(cfg);
        }
        self.persist();
    }

    /// Called every ~150 ms while held: duck sound from apps that started playing meanwhile.
    pub fn tick(&mut self, cfg: &Config) {
        if self.active && cfg.duck_enabled {
            self.duck(cfg);
            self.persist();
        }
    }

    fn duck(&mut self, cfg: &Config) {
        let me = std::process::id();
        let factor = 1.0 - (cfg.duck_percent.min(95) as f32 / 100.0);
        for s in sessions(true) {
            if s.pid == me || self.ducked.iter().any(|h| h.key == (s.endpoint_id.clone(), s.instance_id.clone())) {
                continue;
            }
            let name = crate::mixer::app_name(s.pid);
            if listed(&cfg.duck_exempt, &name) {
                continue;
            }
            // Only sessions that are making sound: others are not heard anyway.
            if !s.active {
                continue;
            }
            if let Ok(orig) = unsafe { s.vol.GetMasterVolume() } {
                if unsafe { s.vol.SetMasterVolume((orig * factor).clamp(0.0, 1.0), std::ptr::null()) }.is_ok() {
                    self.ducked.push(Held { vol: s.vol, key: (s.endpoint_id, s.instance_id), original: orig });
                }
            }
        }
    }

    /// The hold key went up (or the app is quitting).
    pub fn end(&mut self) {
        if !self.active {
            return;
        }
        for h in self.muted.drain(..) {
            let _ = unsafe { h.vol.SetMute(false, std::ptr::null()) };
        }
        for h in self.ducked.drain(..) {
            let _ = unsafe { h.vol.SetMasterVolume(h.original, std::ptr::null()) };
        }
        self.active = false;
        let _ = std::fs::remove_file(state_path());
        crate::mixer::HOLDING.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn persist(&self) {
        let saved = Saved {
            muted: self.muted.iter().map(|h| h.key.clone()).collect(),
            ducked: self.ducked.iter().map(|h| (h.key.0.clone(), h.key.1.clone(), h.original)).collect(),
        };
        if let Ok(text) = serde_json::to_string(&saved) {
            let _ = std::fs::create_dir_all(crate::config::dir());
            let _ = std::fs::write(state_path(), text);
        }
    }
}

impl Drop for Silencer {
    fn drop(&mut self) {
        self.end();
    }
}

/// At startup: if a previous run died while the key was held, put everything back.
pub fn restore_leftovers() {
    let Ok(text) = std::fs::read_to_string(state_path()) else { return };
    let _ = std::fs::remove_file(state_path());
    let Ok(saved) = serde_json::from_str::<Saved>(&text) else { return };
    crate::log::line("restoring audio state left behind by a previous run");
    let cap = sessions(false);
    for (ep, inst) in &saved.muted {
        if let Some(s) = cap.iter().find(|s| &s.endpoint_id == ep && &s.instance_id == inst) {
            let _ = unsafe { s.vol.SetMute(false, std::ptr::null()) };
        }
    }
    let ren = sessions(true);
    for (ep, inst, vol) in &saved.ducked {
        if let Some(s) = ren.iter().find(|s| &s.endpoint_id == ep && &s.instance_id == inst) {
            let _ = unsafe { s.vol.SetMasterVolume(*vol, std::ptr::null()) };
        }
    }
}

