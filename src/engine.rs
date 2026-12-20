//! Background worker: polls devices, decides which microphone should be default, switches it.

use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use crate::{
    config::{Config, DeviceEntry},
    devices::{self, Mic},
    presence,
};

/// What the UI needs to draw itself.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// Priority list with live availability, best first.
    pub devices: Vec<Row>,
    /// Endpoint id of the current default microphone.
    pub default_id: Option<String>,
    pub auto_switch: bool,
    pub headsetcontrol_found: bool,
    /// Headsets HeadsetControl currently reports as powered on (None = helper unavailable).
    pub powered: Option<Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub id: String,
    pub name: String,
    /// Plugged in / enabled in Windows.
    pub connected: bool,
    /// Connected *and* (if power detection applies) switched on.
    pub available: bool,
}

pub type Shared = Arc<Mutex<Config>>;

/// Spawn the polling thread. `notify` is called with a fresh snapshot whenever something changed.
pub fn spawn(cfg: Shared, notify: impl Fn(Snapshot) + Send + 'static) {
    thread::spawn(move || {
        devices::init_com();
        let mut last_target: Option<String> = None;
        let mut last_snapshot_key = String::new();
        loop {
            let poll_ms = {
                let mut c = cfg.lock().unwrap();
                let (snap, target) = tick(&mut c);
                drop(c);

                if snap.auto_switch {
                    if let Some(id) = &target {
                        if last_target.as_deref() != Some(id) && snap.default_id.as_deref() != Some(id) {
                            match devices::set_default_capture(id) {
                                Ok(()) => crate::log::line(format!("default microphone -> {id}")),
                                Err(e) => crate::log::line(format!("switching to {id} failed: {e}")),
                            }
                        }
                    }
                }
                last_target = target;

                let snap = Snapshot { default_id: devices::default_capture_id(), ..snap };
                let key = format!("{:?}", snap);
                if key != last_snapshot_key {
                    last_snapshot_key = key;
                    crate::log::line(format!(
                        "state | default={} | headset={} | rows=[{}]",
                        snap.default_id.as_deref().and_then(|d| snap.devices.iter().find(|r| r.id == d)).map(|r| r.name.as_str()).unwrap_or("none"),
                        match &snap.powered {
                            Some(l) if l.is_empty() => "OFF".to_string(),
                            Some(l) => format!("ON {}", l.join("/")),
                            None => "n/a".to_string(),
                        },
                        snap.devices.iter().map(|r| format!("{}:{}", r.name, if r.available { "on" } else if r.connected { "off" } else { "gone" })).collect::<Vec<_>>().join(", ")
                    ));
                    notify(snap);
                }
                cfg.lock().unwrap().poll_ms
            };
            thread::sleep(Duration::from_millis(poll_ms.clamp(500, 10_000)));
        }
    });
}

/// Log a message only when it differs from the previous one, so a persistent problem is not
/// repeated every poll.
fn log_once(msg: &str) {
    use std::cell::RefCell;
    thread_local!(static LAST: RefCell<String> = const { RefCell::new(String::new()) });
    LAST.with(|l| {
        if *l.borrow() != msg {
            *l.borrow_mut() = msg.to_string();
            crate::log::line(msg);
        }
    });
}

/// Run `f` at most once every few seconds per detector; in between, reuse the last answer.
fn slow(name: &'static str, f: impl FnOnce() -> Result<Vec<String>, String>) -> Result<Vec<String>, String> {
    use std::{cell::RefCell, collections::HashMap, time::{Duration, Instant}};
    type Cache = HashMap<&'static str, (Instant, Result<Vec<String>, String>)>;
    thread_local!(static CACHE: RefCell<Cache> = RefCell::new(HashMap::new()));
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((at, r)) = c.get(name) {
            if at.elapsed() < Duration::from_secs(4) {
                return r.clone();
            }
        }
        let r = f();
        c.insert(name, (Instant::now(), r.clone()));
        r
    })
}

/// One poll: update the config (new devices, learned headset names) and compute the snapshot plus
/// the endpoint id that should be the default right now.
fn tick(cfg: &mut Config) -> (Snapshot, Option<String>) {
    let mics: Vec<Mic> = devices::list_capture().unwrap_or_default();
    let hc_exe = presence::find_headsetcontrol(cfg.headsetcontrol_path.as_deref());
    // Power detectors in order of trust: live HID query, HeadsetControl, BatteryHub's status file
    // (which lags by up to a minute). A detector that cannot run yields None.
    let mut sources: Vec<(&'static str, Option<Vec<String>>)> = Vec::new();
    let mut run = |name: &'static str, r: Result<Vec<String>, String>| match r {
        Ok(v) => sources.push((name, Some(v))),
        Err(e) => {
            log_once(&format!("{name}: {e}"));
            sources.push((name, None));
        }
    };
    run("hid", presence::hyperx_cloud3_connected());
    // The slower detectors only need to run every few seconds (they are used to learn devices
    // and as fallbacks); the live HID query above runs on every poll.
    run("headsetcontrol", slow("headsetcontrol", || match &hc_exe {
        Some(exe) => presence::connected_headsets(exe),
        None => Err("not installed".into()),
    }));
    run("batteryhub", slow("batteryhub", presence::batteryhub_connected));

    let mut changed = false;

    // First run: start the list with whatever is the default now, so installing never changes
    // the current setup until the user reorders things.
    if cfg.devices.is_empty() {
        if let Some(def) = devices::default_capture_id() {
            if let Some(m) = mics.iter().find(|m| m.id == def) {
                cfg.devices.push(DeviceEntry { id: m.id.clone(), name: m.name.clone(), power_name: None, power_source: None });
                changed = true;
            }
        }
    }

    // Register newly seen devices at the bottom of the list; refresh names.
    for m in &mics {
        match cfg.devices.iter_mut().find(|d| d.id == m.id) {
            Some(d) => {
                if d.name != m.name {
                    d.name = m.name.clone();
                    changed = true;
                }
            }
            None => {
                cfg.devices.push(DeviceEntry { id: m.id.clone(), name: m.name.clone(), power_name: None, power_source: None });
                changed = true;
            }
        }
    }

    // Learn which microphones belong to a headset a detector can see: the first (most trusted)
    // detector that reports a matching powered-on headset becomes that microphone's detector.
    for d in cfg.devices.iter_mut() {
        if d.power_source.is_none() && mics.iter().any(|m| m.id == d.id) {
            for (src, list) in &sources {
                if let Some(h) = list.iter().flatten().find(|h| presence::names_match(&d.name, h)) {
                    d.power_name = Some(h.clone());
                    d.power_source = Some((*src).to_string());
                    changed = true;
                    break;
                }
            }
        }
    }
    if changed {
        cfg.save();
    }

    // Is this device's headset switched on? None = no power information, trust Windows.
    let power_of = |d: &DeviceEntry| -> Option<bool> {
        let (name, src) = (d.power_name.as_ref()?, d.power_source.as_deref()?);
        let list = sources.iter().find(|(s, _)| *s == src)?.1.as_ref()?;
        Some(list.iter().any(|h| h == name))
    };
    let known: Vec<(&DeviceEntry, Option<bool>)> = cfg.devices.iter().map(|d| (d, power_of(d))).collect();
    let powered: Option<Vec<String>> = if known.iter().any(|(_, p)| p.is_some()) {
        Some(known.iter().filter(|(_, p)| *p == Some(true)).filter_map(|(d, _)| d.power_name.clone()).collect())
    } else {
        None
    };

    let rows: Vec<Row> = known
        .iter()
        .map(|(d, p)| {
            let connected = mics.iter().any(|m| m.id == d.id);
            Row { id: d.id.clone(), name: d.name.clone(), connected, available: connected && p.unwrap_or(true) }
        })
        .collect();
    let target = rows.iter().find(|r| r.available).map(|r| r.id.clone());
    let snap = Snapshot {
        devices: rows,
        default_id: None,
        auto_switch: cfg.auto_switch,
        headsetcontrol_found: hc_exe.is_some(),
        powered: powered.clone(),
    };
    (snap, target)
}
