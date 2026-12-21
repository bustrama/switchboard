//! Popup windows (details card, tray menu, settings): borderless tao windows hosting a WebView2
//! page. They are created when needed and destroyed when closed, so an idle Switchboard keeps no
//! web engine alive.

use std::{sync::atomic::Ordering, time::Instant};

use serde_json::{Value, json};
use tao::{
    dpi::{LogicalSize, PhysicalPosition},
    event_loop::{EventLoopProxy, EventLoopWindowTarget},
    platform::windows::WindowBuilderExtWindows,
    window::{Window, WindowBuilder, WindowId},
};
use windows::Win32::Foundation::RECT;
use wry::{WebContext, WebView, WebViewBuilder};

use crate::{UserEvent, autostart, config, devices, mixer, engine::{Shared, Snapshot}, mutewatch};

const HTML: &str = include_str!("../ui/app.html");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Card,
    Menu,
    Settings,
    Mixer,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Card => "card",
            Kind::Menu => "menu",
            Kind::Settings => "settings",
            Kind::Mixer => "mixer",
        }
    }
}

#[derive(Default)]
pub struct Outcome {
    pub quit: bool,
    pub card_hover_changed: bool,
    pub cfg_changed: bool,
}

struct Pop {
    window: Window,
    webview: WebView,
    /// Last size the page asked for (logical pixels); lets a hidden popup be shown again at once.
    size: Option<(f64, f64)>,
    anchor: Option<RECT>,
    /// Should be on screen (set by `open`, cleared by `close`); `visible` is what actually is.
    want: bool,
    visible: bool,
    hidden_at: Instant,
    last_pushed: String,
}

pub struct Popups {
    proxy: EventLoopProxy<UserEvent>,
    cfg: Shared,
    ctx: WebContext,
    card: Option<Pop>,
    menu: Option<Pop>,
    settings: Option<Pop>,
    mixer: Option<Pop>,
    mixer_at: Instant,
    card_hover: bool,
}

impl Popups {
    pub fn new(proxy: EventLoopProxy<UserEvent>, cfg: Shared) -> Self {
        let dir = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Switchboard")
            .join("webview");
        Self { proxy, cfg, ctx: WebContext::new(Some(dir)), card: None, menu: None, settings: None, mixer: None, mixer_at: Instant::now(), card_hover: false }
    }

    fn vis(p: &Option<Pop>) -> bool {
        p.as_ref().is_some_and(|p| p.visible)
    }
    pub fn card_open(&self) -> bool {
        Self::vis(&self.card)
    }
    pub fn mixer_open(&self) -> bool {
        Self::vis(&self.mixer)
    }
    /// A popup the user opened on purpose (menu, mixer, settings) is on screen.
    pub fn deliberate_open(&self) -> bool {
        Self::vis(&self.menu) || Self::vis(&self.mixer) || Self::vis(&self.settings)
    }
    pub fn card_hover(&self) -> bool {
        self.card_hover
    }
    /// Screen rectangle of the visible hover card.
    pub fn card_rect(&self) -> Option<RECT> {
        let p = self.card.as_ref().filter(|p| p.visible)?;
        let pos = p.window.outer_position().ok()?;
        let size = p.window.outer_size();
        Some(RECT { left: pos.x, top: pos.y, right: pos.x + size.width as i32, bottom: pos.y + size.height as i32 })
    }

    fn slot(&mut self, kind: Kind) -> &mut Option<Pop> {
        match kind {
            Kind::Card => &mut self.card,
            Kind::Menu => &mut self.menu,
            Kind::Settings => &mut self.settings,
            Kind::Mixer => &mut self.mixer,
        }
    }

    /// Show a popup: reuse the hidden one if it exists (no flash, no web-engine start-up).
    fn open(&mut self, target: &EventLoopWindowTarget<UserEvent>, kind: Kind, anchor: Option<RECT>, snap: &Snapshot, muted: bool) {
        if kind == Kind::Card {
            mutewatch::LEVEL_WANTED.store(true, Ordering::Relaxed);
        }
        if self.slot(kind).is_some() {
            let state = self.state_json(snap, muted);
            let size = {
                let p = self.slot(kind).as_mut().unwrap();
                if p.visible {
                    return;
                }
                p.want = true;
                p.anchor = anchor;
                p.size
            };
            self.push_to(kind, &state);
            if kind == Kind::Mixer {
                self.push_mixer(true);
            }
            if let Some((w, h)) = size {
                self.place(kind, w, h);
            }
            return;
        }
        let framed_popup = kind != Kind::Settings;
        let built = WindowBuilder::new()
            .with_title("Switchboard")
            .with_decorations(false)
            .with_resizable(false)
            .with_visible(false)
            .with_always_on_top(framed_popup)
            .with_skip_taskbar(framed_popup)
            .with_focusable(kind != Kind::Card)
            .with_inner_size(LogicalSize::new(400.0, 300.0))
            .build(target);
        let Ok(window) = built else {
            crate::log::line("cannot create popup window");
            return;
        };
        let proxy = self.proxy.clone();
        let script = format!("window.__VIEW='{}';", kind.name());
        let wv = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_background_color((0x23, 0x26, 0x2b, 255))
            .with_html(HTML)
            .with_initialization_script(script)
            .with_ipc_handler(move |req| {
                let _ = proxy.send_event(UserEvent::Ipc(kind, req.body().clone()));
            })
            .build(&window);
        match wv {
            Ok(webview) => {
                *self.slot(kind) = Some(Pop {
                    window,
                    webview,
                    size: None,
                    anchor,
                    want: true,
                    visible: false,
                    hidden_at: Instant::now(),
                    last_pushed: String::new(),
                });
            }
            Err(e) => crate::log::line(format!("webview: {e}")),
        }
    }

    pub fn open_card(&mut self, t: &EventLoopWindowTarget<UserEvent>, anchor: Option<RECT>, s: &Snapshot, m: bool) {
        self.open(t, Kind::Card, anchor, s, m);
    }

    pub fn open_menu(&mut self, t: &EventLoopWindowTarget<UserEvent>, anchor: Option<RECT>, s: &Snapshot, m: bool) {
        self.close(Kind::Card);
        self.close(Kind::Mixer);
        self.open(t, Kind::Menu, anchor, s, m);
    }

    pub fn open_settings(&mut self, t: &EventLoopWindowTarget<UserEvent>, s: &Snapshot, m: bool) {
        self.close(Kind::Menu);
        self.close(Kind::Mixer);
        if let Some(p) = &self.settings {
            p.window.set_focus();
            return;
        }
        self.open(t, Kind::Settings, None, s, m);
    }

    /// Open the mixer, or close it if it is already open.
    pub fn toggle_mixer(&mut self, t: &EventLoopWindowTarget<UserEvent>, anchor: Option<RECT>, s: &Snapshot, m: bool) {
        if self.mixer_open() {
            self.close(Kind::Mixer);
            return;
        }
        self.close(Kind::Card);
        self.close(Kind::Menu);
        self.open(t, Kind::Mixer, anchor, s, m);
    }

    /// Playback devices for the settings list, refreshed at most every few seconds.
    fn outputs(&self) -> Value {
        thread_local! {
            static CACHE: std::cell::RefCell<Option<(Instant, Value)>> = const { std::cell::RefCell::new(None) };
        }
        CACHE.with(|c| {
            let mut c = c.borrow_mut();
            if let Some((t, v)) = c.as_ref() {
                if t.elapsed().as_secs() < 5 {
                    return v.clone();
                }
            }
            let v = json!(devices::list_render().unwrap_or_default().iter().map(|d| json!({"id": d.id, "name": d.name})).collect::<Vec<_>>());
            *c = Some((Instant::now(), v.clone()));
            v
        })
    }

    /// Apps that have an audio session, for the "which apps get lowered" list (cached for a few seconds).
    fn apps(&self) -> Value {
        thread_local! {
            static CACHE: std::cell::RefCell<Option<(Instant, Value)>> = const { std::cell::RefCell::new(None) };
        }
        CACHE.with(|c| {
            let mut c = c.borrow_mut();
            if let Some((t, v)) = c.as_ref() {
                if t.elapsed().as_secs() < 5 {
                    return v.clone();
                }
            }
            let v = json!(mixer::list(&Default::default(), "").iter().map(|a| json!({"exe": a.exe, "name": a.name})).collect::<Vec<_>>());
            *c = Some((Instant::now(), v.clone()));
            v
        })
    }

    fn mixer_json(&self) -> Value {
        let _slow = crate::util::Slow::new("ui: mixer", 50);
        let dev = devices::default_render_id().unwrap_or_default();
        let saved = self.cfg.lock().unwrap().volumes_for(&dev);
        let name = devices::list_render().unwrap_or_default().into_iter().find(|d| d.id == dev).map(|d| d.name).unwrap_or_default();
        json!({"device": name, "apps": mixer::list(&saved, &dev)})
    }

    /// Refresh the open mixer (throttled); `force` bypasses the throttle.
    pub fn push_mixer(&mut self, force: bool) {
        if !self.mixer_open() && !(force && self.mixer.is_some()) {
            return;
        }
        if !force && self.mixer_at.elapsed().as_millis() < 450 {
            return;
        }
        self.mixer_at = Instant::now();
        let apps = self.mixer_json();
        if let Some(p) = &self.mixer {
            let _ = p.webview.evaluate_script(&format!("window.setMixer&&window.setMixer({apps})"));
        }
    }

    /// Hide a popup (the settings window is destroyed instead: it is rarely used).
    pub fn close(&mut self, kind: Kind) {
        if kind == Kind::Card {
            mutewatch::LEVEL_WANTED.store(false, Ordering::Relaxed);
            self.card_hover = false;
        }
        if kind == Kind::Settings {
            *self.slot(kind) = None;
            return;
        }
        if let Some(p) = self.slot(kind).as_mut() {
            p.want = false;
            if p.visible {
                p.window.set_visible(false);
                p.visible = false;
            }
            p.hidden_at = Instant::now();
        }
    }

    /// Free the web engine of popups that have been hidden for a while.
    pub fn reap(&mut self) {
        for k in [Kind::Card, Kind::Menu, Kind::Mixer] {
            let stale = self.slot(k).as_ref().is_some_and(|p| !p.visible && !p.want && p.hidden_at.elapsed().as_secs() > 180);
            if stale {
                *self.slot(k) = None;
            }
        }
    }

    pub fn close_window(&mut self, id: WindowId) {
        for k in [Kind::Card, Kind::Menu, Kind::Settings, Kind::Mixer] {
            if self.slot(k).as_ref().is_some_and(|p| p.window.id() == id) {
                self.close(k);
            }
        }
    }

    /// The menu and the mixer are dismissed when they lose focus, like a normal menu.
    pub fn focus_lost(&mut self, id: WindowId) {
        for k in [Kind::Menu, Kind::Mixer] {
            if self.slot(k).as_ref().is_some_and(|p| p.visible && p.window.id() == id) {
                self.close(k);
            }
        }
    }

    fn state_json(&self, snap: &Snapshot, muted: bool) -> Value {
        let _slow = crate::util::Slow::new("ui: popup state", 50);
        let c = self.cfg.lock().unwrap().clone();
        // Rows in the user's current order (the engine's snapshot may lag a reorder by one poll).
        let rows: Vec<Value> = c
            .devices
            .iter()
            .filter_map(|e| snap.devices.iter().find(|r| r.id == e.id).map(|r| (e, r)))
            .enumerate()
            .map(|(i, (e, r))| {
                json!({
                    "id": r.id, "name": r.name, "connected": r.connected, "available": r.available,
                    "hasPower": r.has_power_detector, "battery": r.battery, "rank": i + 1,
                    "silence": e.detect_silence_mute, "lock": e.input_volume, "tone": e.tone_eq.is_some(), "nr": e.noise_reduction, "vol": devices::capture_volume(&r.id), "alias": e.alias, "label": config::display_name(&r.name, e.alias.as_deref(), &c.name_style),
                })
            })
            .collect();
        json!({
            "devices": rows,
            "defaultId": snap.default_id,
            "auto": c.auto_switch,
            "lastSwitch": snap.last_switch,
            "muted": muted,
            "startup": autostart::is_enabled(),
            "outputs": self.outputs(),
            "apps": self.apps(),
            "version": env!("CARGO_PKG_VERSION"),
            "cfg": {
                "silence_enabled": c.silence_enabled, "hold_key": c.hold_key, "duck_enabled": c.duck_enabled,
                "duck_percent": c.duck_percent, "feedback_enabled": c.feedback_enabled,
                "feedback_volume": c.feedback_volume, "widget_enabled": c.widget_enabled, "name_style": c.name_style,
                "duck_exempt": c.duck_exempt, "output_follow": c.output_follow, "output_fallback_id": c.output_fallback_id, "mute_key": c.mute_key,
            }
        })
    }

    /// Send state to one popup, skipping the call when nothing changed since the last push.
    fn push_to(&mut self, kind: Kind, state: &Value) {
        let text = state.to_string();
        if let Some(p) = self.slot(kind).as_mut() {
            if p.last_pushed == text {
                return;
            }
            let _ = p.webview.evaluate_script(&format!("window.setState({text})"));
            p.last_pushed = text;
        }
    }

    pub fn push_state(&mut self, snap: &Snapshot, muted: bool) {
        if self.card.is_none() && self.menu.is_none() && self.settings.is_none() && self.mixer.is_none() {
            return;
        }
        let state = self.state_json(snap, muted);
        for k in [Kind::Card, Kind::Menu, Kind::Settings, Kind::Mixer] {
            self.push_to(k, &state);
        }
    }

    pub fn push_level(&self) {
        if let Some(p) = self.card.as_ref().filter(|p| p.visible) {
            let v = f32::from_bits(mutewatch::LEVEL.load(Ordering::Relaxed));
            let _ = p.webview.evaluate_script(&format!("window.setLevel&&window.setLevel({v})"));
        }
    }

    /// Size and place a popup once its page has reported how big it wants to be.
    fn place(&mut self, kind: Kind, w: f64, h: f64) {
        let Some(p) = self.slot(kind).as_mut() else { return };
        p.size = Some((w, h));
        if !p.want {
            return; // sized while hidden: remembered, not shown
        }
        p.window.set_inner_size(LogicalSize::new(w, h));
        let scale = p.window.scale_factor();
        let (pw, ph) = ((w * scale) as i32, (h * scale) as i32);
        let monitor = p.window.current_monitor().or_else(|| p.window.primary_monitor());
        let (mx, my, mw, mh) = monitor
            .map(|m| (m.position().x, m.position().y, m.size().width as i32, m.size().height as i32))
            .unwrap_or((0, 0, 1920, 1080));
        let (x, y) = match (kind, p.anchor) {
            (Kind::Settings, _) | (_, None) => (mx + (mw - pw) / 2, my + (mh - ph) / 2),
            (_, Some(a)) => (a.right - pw, a.top - ph - (8.0 * scale) as i32),
        };
        let x = x.clamp(mx, (mx + mw - pw).max(mx));
        let y = y.clamp(my, (my + mh - ph).max(my));
        p.window.set_outer_position(PhysicalPosition::new(x, y));
        if !p.visible {
            p.visible = true;
            p.window.set_visible(true);
            if kind != Kind::Card {
                p.window.set_focus();
            }
        }
    }
    pub fn handle_ipc(
        &mut self,
        kind: Kind,
        body: &str,
        target: &EventLoopWindowTarget<UserEvent>,
        snap: &Snapshot,
        muted: bool,
    ) -> Outcome {
        let mut out = Outcome::default();
        let Ok(msg) = serde_json::from_str::<Value>(body) else { return out };
        let cmd = msg.get("c").and_then(Value::as_str).unwrap_or("");
        let cfg_arc = self.cfg.clone();
        let set_cfg = move |f: &dyn Fn(&mut config::Config)| {
            let mut c = cfg_arc.lock().unwrap();
            f(&mut c);
            c.save();
        };
        match cmd {
            "ready" => {
                if let Some(p) = self.slot(kind).as_mut() {
                    p.last_pushed.clear(); // the page was not listening before now
                }
                let state = self.state_json(snap, muted);
                self.push_to(kind, &state);
                if kind == Kind::Mixer {
                    self.push_mixer(true);
                }
            }
            "size" => {
                let w = msg.get("w").and_then(Value::as_f64).unwrap_or(400.0);
                let h = msg.get("h").and_then(Value::as_f64).unwrap_or(300.0);
                self.place(kind, w, h);
            }
            "close" => self.close(kind),
            "quit" => out.quit = true,
            "drag" => {
                if let Some(p) = self.slot(kind) {
                    let _ = p.window.drag_window();
                }
            }
            "cardHover" => {
                self.card_hover = msg.get("v").and_then(Value::as_bool).unwrap_or(false);
                out.card_hover_changed = true;
            }
            "appvol" => {
                let exe = msg.get("exe").and_then(Value::as_str).unwrap_or("").to_lowercase();
                let v = msg.get("v").and_then(Value::as_u64).unwrap_or(100).min(100) as u8;
                if !exe.is_empty() {
                    let dev = devices::default_render_id().unwrap_or_default();
                    mixer::set_volume(&exe, v, &dev);
                    let mut c = self.cfg.lock().unwrap();
                    c.device_volumes.entry(dev).or_default().insert(exe, v);
                    if msg.get("final").and_then(Value::as_bool).unwrap_or(false) {
                        c.save();
                    }
                }
            }
            "appmute" => {
                let exe = msg.get("exe").and_then(Value::as_str).unwrap_or("").to_lowercase();
                let dev = devices::default_render_id().unwrap_or_default();
                mixer::set_mute(&exe, msg.get("v").and_then(Value::as_bool).unwrap_or(false), &dev);
                self.push_mixer(true);
            }
            "appforget" => {
                let exe = msg.get("exe").and_then(Value::as_str).unwrap_or("").to_lowercase();
                let mut c = self.cfg.lock().unwrap();
                c.app_volumes.remove(&exe);
                if let Some(d) = c.device_volumes.get_mut(&devices::default_render_id().unwrap_or_default()) {
                    d.remove(&exe);
                }
                c.save();
                drop(c);
                self.push_mixer(true);
            }
            "testkey" => {
                let c = self.cfg.lock().unwrap().clone();
                if let Some(vk) = crate::hotkey::mute_vk(&c.mute_key, crate::hotkey::vk_for(&c.hold_key)) {
                    // Five seconds to click Record in the other app, then a short real key press.
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(5));
                        crate::hotkey::send_key(vk, false);
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        crate::hotkey::send_key(vk, true);
                    });
                }
            }
            "duckapp" => {
                let exe = msg.get("exe").and_then(Value::as_str).unwrap_or("").to_lowercase();
                let lowered = msg.get("v").and_then(Value::as_bool).unwrap_or(true);
                if !exe.is_empty() {
                    set_cfg(&|c| {
                        c.duck_exempt.retain(|x| !x.eq_ignore_ascii_case(&exe));
                        if !lowered {
                            c.duck_exempt.push(exe.clone());
                        }
                    });
                    out.cfg_changed = true;
                }
            }
            "openSettings" => self.open_settings(target, snap, muted),
            "folder" => {
                let _ = std::process::Command::new("explorer").arg(config::dir()).spawn();
            }
            "startup" => {
                autostart::set_enabled(msg.get("v").and_then(Value::as_bool).unwrap_or(false));
            }
            "use" => {
                if let Some(id) = msg.get("id").and_then(Value::as_str) {
                    if let Err(e) = devices::set_default_capture(id) {
                        crate::log::line(format!("use now failed: {e}"));
                    }
                }
            }
            "forget" => {
                if let Some(id) = msg.get("id").and_then(Value::as_str) {
                    set_cfg(&|c| c.devices.retain(|d| d.id != id));
                }
            }
            "reorder" => {
                if let Some(ids) = msg.get("ids").and_then(Value::as_array) {
                    let ids: Vec<&str> = ids.iter().filter_map(Value::as_str).collect();
                    set_cfg(&|c| {
                        let mut old = std::mem::take(&mut c.devices);
                        for id in &ids {
                            if let Some(i) = old.iter().position(|d| d.id == *id) {
                                c.devices.push(old.remove(i));
                            }
                        }
                        c.devices.extend(old);
                    });
                }
            }
            "dev" => {
                let id = msg.get("id").and_then(Value::as_str).unwrap_or("");
                let v = msg.get("v").and_then(Value::as_bool).unwrap_or(false);
                if msg.get("k").and_then(Value::as_str) == Some("alias") {
                    let a = msg.get("v").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    set_cfg(&|c| {
                        if let Some(d) = c.devices.iter_mut().find(|d| d.id == id) {
                            d.alias = if a.is_empty() { None } else { Some(a.clone()) };
                        }
                    });
                    out.cfg_changed = true;
                }
                if msg.get("k").and_then(Value::as_str) == Some("input_volume") {
                    let nv = msg.get("v").and_then(Value::as_u64).map(|n| n.min(100) as u8);
                    set_cfg(&|c| {
                        if let Some(d) = c.devices.iter_mut().find(|d| d.id == id) {
                            d.input_volume = nv;
                        }
                    });
                    out.cfg_changed = true;
                }
                if msg.get("k").and_then(Value::as_str) == Some("noise_reduction") {
                    set_cfg(&|c| {
                        if let Some(d) = c.devices.iter_mut().find(|d| d.id == id) {
                            d.noise_reduction = v;
                        }
                    });
                    out.cfg_changed = true;
                }
                if msg.get("k").and_then(Value::as_str) == Some("tone_eq") {
                    set_cfg(&|c| {
                        if let Some(d) = c.devices.iter_mut().find(|d| d.id == id) {
                            d.tone_eq = if v { Some(crate::eapo::DEFAULT_CURVE.to_string()) } else { None };
                        }
                    });
                    out.cfg_changed = true;
                }
                if msg.get("k").and_then(Value::as_str) == Some("detect_silence_mute") {
                    set_cfg(&|c| {
                        if let Some(d) = c.devices.iter_mut().find(|d| d.id == id) {
                            d.detect_silence_mute = v;
                        }
                    });
                }
            }
            "cfg" => {
                let k = msg.get("k").and_then(Value::as_str).unwrap_or("");
                let v = msg.get("v").cloned().unwrap_or(Value::Null);
                set_cfg(&|c| match (k, &v) {
                    ("auto_switch", Value::Bool(b)) => c.auto_switch = *b,
                    ("silence_enabled", Value::Bool(b)) => c.silence_enabled = *b,
                    ("duck_enabled", Value::Bool(b)) => c.duck_enabled = *b,
                    ("feedback_enabled", Value::Bool(b)) => c.feedback_enabled = *b,
                    ("widget_enabled", Value::Bool(b)) => c.widget_enabled = *b,
                    ("hold_key", Value::String(s)) => c.hold_key = s.clone(),
                    ("mute_key", Value::String(s)) if s.is_empty() || (s.starts_with('F') && s.len() <= 3) => c.mute_key = s.clone(),
                    ("output_follow", Value::Bool(b)) => c.output_follow = *b,
                    ("output_fallback_id", Value::String(s)) => c.output_fallback_id = if s.is_empty() { None } else { Some(s.clone()) },
                    ("name_style", Value::String(s)) if ["full", "brand", "model", "custom"].contains(&s.as_str()) => c.name_style = s.clone(),
                    ("duck_percent", Value::Number(n)) => c.duck_percent = n.as_u64().unwrap_or(60).clamp(10, 95) as u8,
                    ("feedback_volume", Value::Number(n)) => c.feedback_volume = n.as_u64().unwrap_or(30).min(100) as u8,
                    _ => {}
                });
                out.cfg_changed = true;
            }
            "cmp" => {
                match msg.get("k").and_then(Value::as_str).unwrap_or("") {
                    "start" => {
                        let mics: Vec<(String, String)> = msg
                            .get("mics")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|m| Some((m.get("id")?.as_str()?.to_string(), m.get("name")?.as_str()?.to_string())))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let secs = msg.get("secs").and_then(Value::as_u64).unwrap_or(10).clamp(3, 60) as u32;
                        crate::compare::start(mics, secs);
                    }
                    "play" => crate::compare::play(msg.get("i").and_then(Value::as_u64).unwrap_or(0) as usize),
                    "stop" => crate::compare::stop_playback(),
                    _ => {}
                }
                if let Some(p) = self.slot(kind).as_mut() {
                    let _ = p.webview.evaluate_script(&format!("window.setCmp&&window.setCmp({})", crate::compare::status()));
                }
            }
            _ => {}
        }
        if matches!(cmd, "cfg" | "dev" | "reorder" | "forget" | "startup" | "use") {
            let snap = Snapshot { auto_switch: self.cfg.lock().unwrap().auto_switch, ..snap.clone() };
            let state = self.state_json(&snap, muted);
            for k in [Kind::Card, Kind::Menu, Kind::Settings, Kind::Mixer] {
                self.push_to(k, &state);
            }
        }
        out
    }
}
