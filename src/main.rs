#![windows_subsystem = "windows"]

mod autostart;
mod config;
mod devices;
mod engine;
mod log;
mod presence;

use std::sync::{Arc, Mutex};

use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu},
};
use windows::{
    Win32::{Foundation::GetLastError, System::Threading::CreateMutexW},
    core::w,
};

use config::Config;
use engine::Snapshot;

enum UserEvent {
    State(Snapshot),
    Menu(MenuEvent),
}

fn make_icon(rgb: [u8; 3]) -> Icon {
    // A filled disc with a soft edge; generated in code to keep the binary asset-free.
    const N: u32 = 32;
    let mut px = Vec::with_capacity((N * N * 4) as usize);
    let c = (N as f32 - 1.0) / 2.0;
    for y in 0..N {
        for x in 0..N {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let a = (c + 0.5 - d).clamp(0.0, 1.0);
            px.extend_from_slice(&[rgb[0], rgb[1], rgb[2], (a * 255.0) as u8]);
        }
    }
    Icon::from_rgba(px, N, N).expect("icon")
}

fn build_menu(snap: &Snapshot) -> Menu {
    let menu = Menu::new();
    let active = snap
        .devices
        .iter()
        .find(|r| Some(&r.id) == snap.default_id.as_ref())
        .map(|r| r.name.as_str())
        .unwrap_or("none");
    let _ = menu.append(&MenuItem::with_id("noop", format!("Active: {active}"), false, None));
    let _ = menu.append(&PredefinedMenuItem::separator());

    let n = snap.devices.len();
    for (i, r) in snap.devices.iter().enumerate() {
        let mark = if Some(&r.id) == snap.default_id.as_ref() {
            "\u{25CF}"
        } else if r.available {
            "\u{25CB}"
        } else {
            "\u{2013}"
        };
        let status = if !r.connected {
            " (not connected)"
        } else if !r.available {
            " (off)"
        } else {
            ""
        };
        let sub = Submenu::new(format!("{mark}  {}. {}{status}", i + 1, r.name), true);
        let _ = sub.append(&MenuItem::with_id(format!("up:{i}"), "Move up", i > 0, None));
        let _ = sub.append(&MenuItem::with_id(format!("down:{i}"), "Move down", i + 1 < n, None));
        let _ = sub.append(&MenuItem::with_id(format!("use:{i}"), "Use now", r.connected, None));
        let _ = sub.append(&MenuItem::with_id(format!("forget:{i}"), "Forget", !r.connected, None));
        let _ = menu.append(&sub);
    }
    if n == 0 {
        let _ = menu.append(&MenuItem::with_id("noop2", "No microphones found", false, None));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());

    let _ = menu.append(&CheckMenuItem::with_id("auto", "Switch automatically", true, snap.auto_switch, None));
    let _ = menu.append(&CheckMenuItem::with_id("startup", "Start with Windows", true, autostart::is_enabled(), None));
    if !snap.headsetcontrol_found {
        let _ = menu.append(&MenuItem::with_id(
            "hc",
            "Wireless headset detection: HeadsetControl not found",
            false,
            None,
        ));
    }
    let _ = menu.append(&MenuItem::with_id("folder", "Open settings folder", true, None));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("quit", "Quit", true, None));
    menu
}

fn main() {
    // Single instance.
    unsafe {
        let _ = CreateMutexW(None, true, w!("Local\\Switchboard.SingleInstance"));
        if GetLastError().0 == 183 {
            return; // ERROR_ALREADY_EXISTS
        }
    }

    let cfg: engine::Shared = Arc::new(Mutex::new(Config::load()));
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let p = proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e| {
        let _ = p.send_event(UserEvent::Menu(e));
    })));

    let p = proxy.clone();
    engine::spawn(cfg.clone(), move |s| {
        let _ = p.send_event(UserEvent::State(s));
    });

    let mut tray: Option<TrayIcon> = None;
    let mut last = Snapshot::default();

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let tao::event::Event::UserEvent(ev) = event else { return };
        match ev {
            UserEvent::State(snap) => {
                let icon = make_icon(if snap.auto_switch { [0x2e, 0xcc, 0x71] } else { [0x95, 0xa5, 0xa6] });
                let tip = format!("Switchboard \u{2013} mic: {}", snap
                    .devices
                    .iter()
                    .find(|r| Some(&r.id) == snap.default_id.as_ref())
                    .map(|r| r.name.as_str())
                    .unwrap_or("none"));
                match &tray {
                    None => {
                        tray = TrayIconBuilder::new()
                            .with_menu(Box::new(build_menu(&snap)))
                            .with_tooltip(tip)
                            .with_icon(icon)
                            .build()
                            .map_err(|e| log::line(format!("tray: {e}")))
                            .ok();
                    }
                    Some(t) => {
                        t.set_menu(Some(Box::new(build_menu(&snap))));
                        let _ = t.set_tooltip(Some(tip));
                        let _ = t.set_icon(Some(icon));
                    }
                }
                last = snap;
            }
            UserEvent::Menu(e) => {
                let id = e.id.0.as_str();
                let mut c = cfg.lock().unwrap();
                let index = |prefix: &str| id.strip_prefix(prefix).and_then(|n| n.parse::<usize>().ok());
                if let Some(i) = index("up:") {
                    // Rows mirror cfg.devices one-to-one.
                    if i > 0 && i < c.devices.len() {
                        c.devices.swap(i, i - 1);
                    }
                } else if let Some(i) = index("down:") {
                    if i + 1 < c.devices.len() {
                        c.devices.swap(i, i + 1);
                    }
                } else if let Some(i) = index("forget:") {
                    if i < c.devices.len() {
                        c.devices.remove(i);
                    }
                } else if let Some(i) = index("use:") {
                    if let Some(d) = c.devices.get(i) {
                        let _ = devices::set_default_capture(&d.id);
                    }
                } else if id == "auto" {
                    c.auto_switch = !c.auto_switch;
                } else if id == "startup" {
                    autostart::set_enabled(!autostart::is_enabled());
                } else if id == "folder" {
                    let _ = std::process::Command::new("explorer").arg(config::dir()).spawn();
                } else if id == "quit" {
                    *flow = ControlFlow::Exit;
                }
                c.save();
                drop(c);
                // Repaint right away with the new order; the worker refreshes live state next tick.
                if let Some(t) = &tray {
                    let cfg_now = cfg.lock().unwrap();
                    let mut snap = last.clone();
                    snap.auto_switch = cfg_now.auto_switch;
                    snap.devices = cfg_now
                        .devices
                        .iter()
                        .filter_map(|d| snap.devices.iter().find(|r| r.id == d.id).cloned())
                        .collect();
                    t.set_menu(Some(Box::new(build_menu(&snap))));
                    last = snap;
                }
            }
        }
    });
}
