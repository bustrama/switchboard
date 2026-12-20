#![windows_subsystem = "windows"]

mod autostart;
mod config;
mod devices;
mod engine;
mod hotkey;
mod log;
mod mixer;
mod mutewatch;
mod output;
mod presence;
mod silence;
mod ui;
mod util;
mod widget;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::{
    Win32::{Foundation::{GetLastError, POINT, RECT}, System::Threading::CreateMutexW, UI::WindowsAndMessaging::GetCursorPos},
    core::w,
};

use config::Config;
use engine::Snapshot;
use ui::{Kind, Popups};
use widget::{PillState, Widget, WidgetEvent};

pub enum UserEvent {
    State(Snapshot),
    Muted(bool),
    Ipc(Kind, String),
    Pill(WidgetEvent),
    Tray(TrayIconEvent),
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

/// Inner part of a Windows friendly name: "Microphone (Razer Seiren V3 Mini)" -> "Razer Seiren V3 Mini".
pub fn inner_name(n: &str) -> &str {
    n.rfind('(').and_then(|i| n[i + 1..].strip_suffix(')')).unwrap_or(n)
}

/// Short label for the pill: whole words, at most 22 characters.
fn pill_label(n: &str) -> String {
    let mut words: Vec<&str> = n.split(' ').collect();
    let mut s = words.join(" ");
    while s.chars().count() > 22 && words.len() > 1 {
        words.pop();
        s = words.join(" ");
    }
    s
}

fn dot_color(snap: &Snapshot, muted: bool) -> [u8; 3] {
    if muted {
        return [0xff, 0x6b, 0x6b];
    }
    match snap.devices.iter().position(|d| Some(&d.id) == snap.default_id.as_ref()) {
        Some(0) => [0x2e, 0xcc, 0x71],
        Some(_) => [0x4c, 0xc9, 0xf0],
        None => [0x6b, 0x71, 0x78],
    }
}

fn main() {
    if std::env::args().any(|a| a == "--restore") {
        silence::restore_leftovers();
        return;
    }
    // Single instance.
    unsafe {
        let _ = CreateMutexW(None, true, w!("Local\\Switchboard.SingleInstance"));
        if GetLastError().0 == 183 {
            return; // ERROR_ALREADY_EXISTS
        }
    }
    silence::restore_leftovers();

    let cfg: engine::Shared = Arc::new(Mutex::new(Config::load()));
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    hotkey::spawn(cfg.clone());
    mixer::spawn(cfg.clone());

    let p = proxy.clone();
    engine::spawn(cfg.clone(), move |s| {
        let _ = p.send_event(UserEvent::State(s));
    });
    let p = proxy.clone();
    mutewatch::spawn(cfg.clone(), move |m| {
        let _ = p.send_event(UserEvent::Muted(m));
    });

    let p = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = p.send_event(UserEvent::Tray(e));
    }));

    let mut tray: Option<TrayIcon> = None;
    let mut pill: Option<Widget> = None;
    let mut popups = Popups::new(proxy.clone(), cfg.clone());
    let mut snap = Snapshot::default();
    let mut muted = false;
    let mut have_state = false;
    let mut last_pill_tick = Instant::now() - Duration::from_secs(5);

    // Hover handling: the pill reports mouse movement; leaving is detected by polling the cursor,
    // which (unlike WM_MOUSELEAVE) does not flap while windows are shown or re-ordered.
    let mut hover_active = false;
    let mut hover_since: Option<Instant> = None;
    let mut leave_since: Option<Instant> = None;
    let mut suppress_card = false;
    let mut last_tip = String::new();
    let mut last_dot = [0u8; 3];
    event_loop.run(move |event, target, flow| {
        let wake = if hover_active || popups.card_open() { Duration::from_millis(50) } else if popups.mixer_open() { Duration::from_millis(150) } else { Duration::from_millis(400) };
        *flow = ControlFlow::WaitUntil(Instant::now() + wake);

        // Create the pill once the loop runs (it needs the message pump of this thread).
        if pill.is_none() {
            let p = proxy.clone();
            pill = Widget::new(move |e| {
                let _ = p.send_event(UserEvent::Pill(e));
            });
        }

        let refresh_pill = |pill: &mut Option<Widget>, snap: &Snapshot, muted: bool, have: bool, enabled: bool| {
            if let Some(w) = pill {
                let state = (have && enabled)
                    .then(|| snap.devices.iter().find(|d| Some(&d.id) == snap.default_id.as_ref()))
                    .flatten()
                    .map(|d| {
                        let cfg = cfg.lock().unwrap();
                        let alias = cfg.devices.iter().find(|e| e.id == d.id).and_then(|e| e.alias.clone());
                        let label = config::display_name(&d.name, alias.as_deref(), &cfg.name_style);
                        let mut text = pill_label(&label);
                        if muted {
                            text.push_str(" · muted");
                        }
                        PillState { text, dot: dot_color(snap, muted), muted }
                    });
                w.update(state.as_ref());
            }
        };

        match event {
            Event::NewEvents(_) | Event::MainEventsCleared => {
                let now = Instant::now();
                if hover_active || popups.card_open() {
                    let mut pt = POINT::default();
                    let _ = unsafe { GetCursorPos(&mut pt) };
                    let inside = |r: &RECT| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
                    let over_pill = pill.as_ref().and_then(|p| p.rect()).is_some_and(|r| inside(&r));
                    let over_card = popups.card_rect().is_some_and(|r| inside(&r));
                    if !over_pill {
                        suppress_card = false;
                        hover_since = None;
                    } else if !popups.card_open() && !popups.deliberate_open() && !suppress_card {
                        let since = *hover_since.get_or_insert(now);
                        if now.duration_since(since) > Duration::from_millis(220) {
                            hover_since = None;
                            let anchor = pill.as_ref().and_then(|p| p.rect());
                            popups.open_card(target, anchor, &snap, muted);
                        }
                    }
                    if popups.card_open() {
                        if over_pill || over_card {
                            leave_since = None;
                        } else if now.duration_since(*leave_since.get_or_insert(now)) > Duration::from_millis(300) {
                            leave_since = None;
                            popups.close(Kind::Card);
                        }
                        popups.push_level();
                    }
                    if !over_pill && !popups.card_open() {
                        hover_active = false;
                    }
                }
                popups.push_mixer(false);
                if now.duration_since(last_pill_tick) > Duration::from_millis(900) {
                    last_pill_tick = now;
                    popups.reap();
                    let enabled = cfg.lock().unwrap().widget_enabled;
                    refresh_pill(&mut pill, &snap, muted, have_state, enabled);
                }
            }            Event::UserEvent(UserEvent::State(s)) => {
                snap = s;
                have_state = true;
                let icon = make_icon(dot_color(&snap, muted));
                let tip = format!(
                    "Switchboard - mic: {}",
                    snap.devices
                        .iter()
                        .find(|r| Some(&r.id) == snap.default_id.as_ref())
                        .map(|r| inner_name(&r.name))
                        .unwrap_or("none")
                );
                let dot = dot_color(&snap, muted);
                let changed = tip != last_tip || dot != last_dot;
                last_tip = tip.clone();
                last_dot = dot;
                match &tray {
                    Some(_) if !changed => {}
                    None => {
                        tray = TrayIconBuilder::new()
                            .with_tooltip(tip)
                            .with_icon(icon)
                            .build()
                            .map_err(|e| log::line(format!("tray: {e}")))
                            .ok();
                    }
                    Some(t) => {
                        let _ = t.set_tooltip(Some(tip));
                        let _ = t.set_icon(Some(icon));
                    }
                }
                let enabled = cfg.lock().unwrap().widget_enabled;
                refresh_pill(&mut pill, &snap, muted, have_state, enabled);
                popups.push_state(&snap, muted);
            }
            Event::UserEvent(UserEvent::Muted(m)) => {
                muted = m;
                if let Some(t) = &tray {
                    let _ = t.set_icon(Some(make_icon(dot_color(&snap, muted))));
                }
                let enabled = cfg.lock().unwrap().widget_enabled;
                refresh_pill(&mut pill, &snap, muted, have_state, enabled);
                popups.push_state(&snap, muted);
            }
            Event::UserEvent(UserEvent::Pill(e)) => match e {
                WidgetEvent::HoverStart => hover_active = true,
                WidgetEvent::HoverEnd => {}
                WidgetEvent::Click => {
                    suppress_card = true;
                    let anchor = pill.as_ref().and_then(|p| p.rect());
                    popups.toggle_mixer(target, anchor, &snap, muted);
                }
                WidgetEvent::RightClick => {
                    suppress_card = true;
                    let anchor = pill.as_ref().and_then(|p| p.rect());
                    popups.open_menu(target, anchor, &snap, muted);
                }
            },            Event::UserEvent(UserEvent::Tray(e)) => {
                if let TrayIconEvent::Click { rect, button, button_state: MouseButtonState::Up, .. } = e {
                    let anchor = Some(RECT {
                        left: rect.position.x as i32,
                        top: rect.position.y as i32,
                        right: (rect.position.x + rect.size.width as f64) as i32,
                        bottom: (rect.position.y + rect.size.height as f64) as i32,
                    });
                    match button {
                        MouseButton::Left => popups.open_settings(target, &snap, muted),
                        MouseButton::Right => popups.open_menu(target, anchor, &snap, muted),
                        _ => {}
                    }
                }
            }
            Event::UserEvent(UserEvent::Ipc(kind, body)) => {
                let outcome = popups.handle_ipc(kind, &body, target, &snap, muted);
                if outcome.quit {
                    *flow = ControlFlow::Exit;
                }
                if outcome.cfg_changed {
                    let enabled = cfg.lock().unwrap().widget_enabled;
                    refresh_pill(&mut pill, &snap, muted, have_state, enabled);
                }
            }
            Event::WindowEvent { window_id, event: WindowEvent::Focused(false), .. } => {
                popups.focus_lost(window_id);
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } => {
                popups.close_window(window_id);
            }
            _ => {}
        }
    });
}
