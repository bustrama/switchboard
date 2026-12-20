//! Global "hold key" detection (low-level keyboard hook) and the worker that drives `Silencer`.
//!
//! The hook never swallows the key, so the app you are dictating into still sees it. A lost
//! key-up (hook timeout, secure desktop) cannot leave things muted: while held, the worker also
//! polls the real key state every 150 ms.

use std::{
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};

use windows::Win32::{
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY},
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, MSG, SetWindowsHookExW,
            TranslateMessage, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};

use crate::{engine::Shared, silence::Silencer};

enum Event {
    Down,
    Up,
}

static TX: OnceLock<Mutex<Sender<Event>>> = OnceLock::new();
static VK: AtomicU32 = AtomicU32::new(0xA3); // VK_RCONTROL
static DOWN: AtomicBool = AtomicBool::new(false);
/// Milliseconds (process clock) of the last key event seen for the hold key, repeats included.
static LAST_EVENT: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// Virtual-key code for a `hold_key` name from the config.
pub fn vk_for(name: &str) -> u32 {
    match name {
        "LeftCtrl" => 0xA2,
        "RightAlt" => 0xA5,
        "RightShift" => 0xA1,
        "CapsLock" => 0x14,
        n if n.starts_with('F') => n[1..].parse::<u32>().ok().filter(|f| (13..=24).contains(f)).map(|f| 0x70 + f - 1).unwrap_or(0xA3),
        _ => 0xA3,
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if kb.vkCode == VK.load(Ordering::Relaxed) {
            let msg = wparam.0 as u32;
            LAST_EVENT.store(now_ms(), Ordering::Relaxed);
            let event = if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                // Ignore auto-repeat: only the first down counts.
                (!DOWN.swap(true, Ordering::Relaxed)).then_some(Event::Down)
            } else if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                DOWN.swap(false, Ordering::Relaxed).then_some(Event::Up)
            } else {
                None
            };
            if let (Some(ev), Some(tx)) = (event, TX.get()) {
                let _ = tx.lock().unwrap().send(ev);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Press or release a key for other apps (their push-to-mute keybind).
pub(crate) fn send_key(vk: u32, up: bool) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk as u16),
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
}

/// Virtual-key of the configured push-to-mute key (F13..F24 only, never the hold key itself).
pub(crate) fn mute_vk(name: &str, hold: u32) -> Option<u32> {
    let vk = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()).filter(|f| (13..=24).contains(f)).map(|f| 0x70 + f - 1)?;
    (vk != hold).then_some(vk)
}

/// Start the hook thread and the worker thread.
pub fn spawn(cfg: Shared) {
    let (tx, rx) = mpsc::channel::<Event>();
    let _ = TX.set(Mutex::new(tx));

    thread::spawn(|| unsafe {
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(hmod.into()), 0) {
            Ok(_) => {
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            Err(e) => crate::log::line(format!("keyboard hook failed: {e}")),
        }
    });

    thread::spawn(move || {
        crate::devices::init_com();
        let mut silencer = Silencer::default();
        let mut key_down: Option<u32> = None;
        loop {
            // Keep the hook's key in step with the config.
            let key = vk_for(&cfg.lock().unwrap().hold_key);
            VK.store(key, Ordering::Relaxed);

            match rx.recv_timeout(Duration::from_millis(150)) {
                Ok(Event::Down) => {
                    let c = cfg.lock().unwrap().clone();
                    if let (None, Some(vk)) = (key_down, mute_vk(&c.mute_key, key)) {
                        send_key(vk, false);
                        key_down = Some(vk);
                    }
                    if c.silence_enabled || c.duck_enabled {
                        silencer.begin(&c);
                        if c.silence_enabled && crate::silence::UNSUPPORTED.load(Ordering::Relaxed) {
                            let mut w = cfg.lock().unwrap();
                            w.silence_enabled = false;
                            w.save();
                        }
                    }
                }
                Ok(Event::Up) => {
                    silencer.end();
                    if let Some(vk) = key_down.take() {
                        send_key(vk, true);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if silencer.is_active() || key_down.is_some() {
                        // Safety net for a lost key-up. Another app's keyboard hook may swallow the key so that
                        // GetAsyncKeyState reads 'up' while it is physically held; auto-repeat events still
                        // reach this hook, so only trust 'up' once the key has also been silent for a while.
                        let async_down = unsafe { GetAsyncKeyState(key as i32) } < 0;
                        let recent = now_ms().saturating_sub(LAST_EVENT.load(Ordering::Relaxed)) < 1500;
                        let still_down = async_down || recent;
                        if still_down {
                            if silencer.is_active() {
                                let c = cfg.lock().unwrap().clone();
                                silencer.tick(&c);
                            }
                        } else {
                            DOWN.store(false, Ordering::Relaxed);
                            silencer.end();
                            if let Some(vk) = key_down.take() {
                                send_key(vk, true);
                            }
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}
