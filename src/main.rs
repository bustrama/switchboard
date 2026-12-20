#![windows_subsystem = "windows"]

mod autostart;
mod config;
mod devices;
mod engine;
mod hotkey;
mod log;
mod mixer;
mod mutewatch;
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
    Win32::{Foundation::GetLastError, System::Threading::CreateMutexW},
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

    // Hover bookkeeping for the details card.
    let mut pill_hover = false;
    let mut show_card_at: Option<Instant> = None;
    let mut hide_card_at: Option<Instant> = None;

    event_loop.run(move |event, target, flow| {
        let wake = if popups.card_open() { Duration::from_millis(60) } else if popups.mixer_open() { Duration::from_millis(150) } else { Duration::from_millis(400) };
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
                        PillState { text: pill_label(&label), dot: dot_color(snap, muted), muted }
                    });
                w.update(state.as_ref());
            }
        };

        match event {
            Event::NewEvents(_) | Event::MainEventsCleared => {
                let now = Instant::now();
                if show_card_at.is_some_and(|t| now >= t) {
                    show_card_at = None;
                    if pill_hover && !popups.card_open() {
                        let anchor = pill.as_ref().and_then(|p| p.rect());
                        popups.open_card(target, anchor, &snap, muted);
                    }
                }
                if hide_card_at.is_some_and(|t| now >= t) {
                    hide_card_at = None;
                    if !pill_hover && !popups.card_hover() {
                        popups.close(Kind::Card);
                    }
                }
                if popups.card_open() {
                    popups.push_level();
                }
                popups.push_mixer(false);
                if now.duration_since(last_pill_tick) > Duration::from_millis(900) {
                    last_pill_tick = now;
                    let enabled = cfg.lock().unwrap().widget_enabled;
                    refresh_pill(&mut pill, &snap, muted, have_state, enabled);
                }
            }
            Event::UserEvent(UserEvent::State(s)) => {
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
                match &tray {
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
                WidgetEvent::HoverStart => {
                    if !pill_hover {
                        pill_hover = true;
                        hide_card_at = None;
                        if !popups.card_open() {
                            show_card_at = Some(Instant::now() + Duration::from_millis(250));
                        }
                    }
                }
                WidgetEvent::HoverEnd => {
                    pill_hover = false;
                    show_card_at = None;
                    hide_card_at = Some(Instant::now() + Duration::from_millis(350));
                }
                WidgetEvent::Click => {
                    popups.close(Kind::Card);
                    pill_hover = false;
                    let anchor = pill.as_ref().and_then(|p| p.rect());
                    popups.open_mixer(target, anchor);
                }
                WidgetEvent::RightClick => {
                    popups.close(Kind::Card);
                    let anchor = pill.as_ref().and_then(|p| p.rect());
                    popups.open_menu(target, anchor, &snap, muted);
                }
            },
            Event::UserEvent(UserEvent::Tray(e)) => {
                if let TrayIconEvent::Click { rect, button, button_state: MouseButtonState::Up, .. } = e {
                    let anchor = Some(windows::Win32::Foundation::RECT {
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
                if outcome.card_hover_changed {
                    if popups.card_hover() {
                        hide_card_at = None;
                    } else {
                        hide_card_at = Some(Instant::now() + Duration::from_millis(250));
                    }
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
