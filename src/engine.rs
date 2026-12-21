//! Background worker: polls devices, decides which microphone should be default, switches it.
//!
//! All slow I/O (HID query, helper process, file reads) happens *without* holding the config
//! lock, so the UI thread never waits on a poll.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use crate::{
    config::{Config, DeviceEntry},
    devices::{self, Mic},
    presence,
};

/// What the UI needs to draw itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// Priority list with live availability, best first.
    pub devices: Vec<Row>,
    /// Endpoint id of the current default microphone.
    pub default_id: Option<String>,
    pub auto_switch: bool,
    /// Local time (HH:MM:SS) and endpoint id of the last automatic switch.
    pub last_switch: Option<(String, String)>,
    /// Headsets currently reported as powered on, for detectors that know them.
    pub powered: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub name: String,
    /// Plugged in / enabled in Windows.
    pub connected: bool,
    /// Connected *and* (if power detection applies) switched on.
    pub available: bool,
    /// Whether this microphone has a power detector (wireless headset).
    pub has_power_detector: bool,
    /// Battery percentage of the headset, when a detector knows it.
    pub battery: Option<u8>,
}

pub type Shared = Arc<Mutex<Config>>;

/// Per-detector memory: the last good answer and how many reads in a row failed since.
#[derive(Default)]
struct DetectorState {
    last_ok: Option<Vec<String>>,
    failures: u32,
    next_try: Option<Instant>,
    last_run: Option<Instant>,
}

struct Detectors {
    state: HashMap<&'static str, DetectorState>,
    logged: HashMap<&'static str, String>,
}

impl Detectors {
    fn new() -> Self {
        Self { state: HashMap::new(), logged: HashMap::new() }
    }

    /// Run one detector. `min_interval` throttles slow ones; `Err` holds the last good answer for
    /// a few reads (transient HID/IO hiccups) before the detector counts as unavailable.
    fn run(
        &mut self,
        name: &'static str,
        min_interval: Duration,
        f: impl FnOnce() -> Result<Vec<String>, String>,
    ) -> Option<Vec<String>> {
        let st = self.state.entry(name).or_default();
        if let Some(t) = st.next_try {
            if Instant::now() < t {
                return st.last_ok.clone().filter(|_| st.failures < 6);
            }
        }
        if let Some(t) = st.last_run {
            if t.elapsed() < min_interval {
                return st.last_ok.clone().filter(|_| st.failures < 6);
            }
        }
        st.last_run = Some(Instant::now());
        match f() {
            Ok(v) => {
                st.last_ok = Some(v.clone());
                st.failures = 0;
                st.next_try = None;
                self.logged.remove(name);
                Some(v)
            }
            Err(e) => {
                st.failures += 1;
                // A detector that keeps failing (not installed, dongle absent) is retried slowly.
                if st.failures >= 6 {
                    st.next_try = Some(Instant::now() + Duration::from_secs(5));
                }
                if self.logged.get(name) != Some(&e) {
                    crate::log::line(format!("{name}: {e}"));
                    self.logged.insert(name, e);
                }
                st.last_ok.clone().filter(|_| st.failures < 6)
            }
        }
    }
}

/// Spawn the polling thread. `notify` is called with a fresh snapshot whenever something changed.
pub fn spawn(cfg: Shared, notify: impl Fn(Snapshot) + Send + 'static) {
    thread::spawn(move || {
        devices::init_com();
        let mut detectors = Detectors::new();
        let mut last_target: Option<String> = None;
        let mut pending: Option<(String, u8)> = None;
        let mut last_switch: Option<(String, String)> = None;
        let mut last_snapshot: Option<Snapshot> = None;
        let mut follower = crate::output::Follower::default();

        loop {
            // 1. Read config (short lock).
            let view = cfg.lock().unwrap().clone();

            // 2. Poll hardware (no lock held).
            let slow = crate::util::Slow::new("device poll", 200);
            let (mut snap, updates, target) = tick(&view, &mut detectors);
            drop(slow);

            // 3. Merge discoveries back into the live config (short lock; keeps UI reordering).
            if !updates.is_empty() {
                let mut c = cfg.lock().unwrap();
                for u in updates {
                    u.apply(&mut c);
                }
                c.save();
            }

            // 4. Decide, with a two-read confirmation so one odd read never flips the default.
            let default_now = devices::default_capture_id();
            if view.auto_switch {
                if let Some(id) = &target {
                    if last_target.as_ref() != Some(id) {
                        let confirmed = match &pending {
                            Some((p, n)) if p == id => *n + 1,
                            _ => 1,
                        };
                        pending = Some((id.clone(), confirmed));
                        if confirmed >= 2 {
                            if default_now.as_deref() != Some(id) {
                                match devices::set_default_capture(id) {
                                    Ok(()) => {
                                        crate::log::line(format!("default microphone -> {id}"));
                                        last_switch = Some((crate::util::local_hms(), id.clone()));
                                    }
                                    Err(e) => crate::log::line(format!("switching to {id} failed: {e}")),
                                }
                            }
                            last_target = Some(id.clone());
                            pending = None;
                        }
                    } else {
                        pending = None;
                    }
                }
            } else {
                last_target = None;
                pending = None;
            }

            for e in view.devices.iter().filter(|e| e.input_volume.is_some()) {
                let want = e.input_volume.unwrap_or(100);
                if let Some(cur) = devices::capture_volume(&e.id) {
                    if cur != want {
                        match devices::set_capture_volume(&e.id, want) {
                            Ok(()) => crate::log::line(format!("input volume {} -> {want}% (was {cur}%)", e.name)),
                            Err(err) => crate::log::line(format!("setting input volume for {} failed: {err}", e.name)),
                        }
                    }
                }
            }

            crate::eapo::sync(&view.devices);

            follower.step(&view, &snap.devices, &cfg);

            // 5. Publish if anything the UI shows changed.
            snap.default_id = devices::default_capture_id();
            snap.last_switch = last_switch.clone();
            if last_snapshot.as_ref() != Some(&snap) {
                crate::log::line(format!(
                    "state | default={} | headset={} | rows=[{}]",
                    snap.default_id
                        .as_deref()
                        .and_then(|d| snap.devices.iter().find(|r| r.id == d))
                        .map(|r| r.name.as_str())
                        .unwrap_or("none"),
                    match &snap.powered {
                        Some(l) if l.is_empty() => "OFF".to_string(),
                        Some(l) => format!("ON {}", l.join("/")),
                        None => "n/a".to_string(),
                    },
                    snap.devices
                        .iter()
                        .map(|r| format!(
                            "{}:{}",
                            r.name,
                            if r.available { "on" } else if r.connected { "off" } else { "gone" }
                        ))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                last_snapshot = Some(snap.clone());
                notify(snap);
            }

            // While a change waits for its confirming read, read again soon.
            let confirming = follower.confirming() || (pending.is_some() && target.is_some());
            thread::sleep(Duration::from_millis(if confirming { 100 } else { view.poll_ms.clamp(250, 10_000) }));
        }
    });
}

/// A change discovered during a poll, applied to the live config under a short lock.
enum Update {
    Add(DeviceEntry),
    Rename { id: String, name: String },
    Learn { id: String, power_name: String, source: String },
}

impl Update {
    fn apply(self, c: &mut Config) {
        match self {
            Update::Add(e) => {
                if !c.devices.iter().any(|d| d.id == e.id) {
                    c.devices.push(e);
                }
            }
            Update::Rename { id, name } => {
                if let Some(d) = c.devices.iter_mut().find(|d| d.id == id) {
                    d.name = name;
                }
            }
            Update::Learn { id, power_name, source } => {
                if let Some(d) = c.devices.iter_mut().find(|d| d.id == id) {
                    d.power_name = Some(power_name);
                    d.power_source = Some(source);
                }
            }
        }
    }
}

/// One poll. Pure with respect to the config: returns what should change instead of changing it.
fn tick(cfg: &Config, det: &mut Detectors) -> (Snapshot, Vec<Update>, Option<String>) {
    let mics: Vec<Mic> = devices::list_capture().unwrap_or_default();
    let hc_exe = presence::find_headsetcontrol(cfg.headsetcontrol_path.as_deref());

    // Detectors in order of trust: live HID query, HeadsetControl, BatteryHub's status file (which
    // lags by up to a minute, so it only learns and acts as a last resort).
    let slow = Duration::from_secs(4);
    let mut sources: Vec<(&'static str, Option<Vec<String>>)> = Vec::new();
    sources.push(("hid", det.run("hid", Duration::ZERO, presence::hyperx_cloud3_connected)));
    sources.push((
        "headsetcontrol",
        det.run("headsetcontrol", slow, || match &hc_exe {
            Some(exe) => presence::connected_headsets(exe),
            None => Err("not installed".into()),
        }),
    ));
    let bh = presence::batteryhub_devices();
    sources.push((
        "batteryhub",
        det.run("batteryhub", slow, || {
            bh.as_ref()
                .map(|v| v.iter().filter(|d| d.connected).map(|d| d.name.clone()).collect())
                .map_err(|e| e.clone())
        }),
    ));

    let mut updates: Vec<Update> = Vec::new();
    let mut known: Vec<DeviceEntry> = cfg.devices.clone();

    // First run: start the list with whatever is the default now, so installing never changes
    // the current setup until the user reorders things.
    if known.is_empty() {
        if let Some(def) = devices::default_capture_id() {
            if let Some(m) = mics.iter().find(|m| m.id == def) {
                let e = DeviceEntry { id: m.id.clone(), name: m.name.clone(), power_name: None, power_source: None, detect_silence_mute: false, alias: None, input_volume: None, tone_eq: None, noise_reduction: false };
                known.push(e.clone());
                updates.push(Update::Add(e));
            }
        }
    }
    // Register newly seen devices at the bottom of the list; refresh names.
    for m in &mics {
        match known.iter_mut().find(|d| d.id == m.id) {
            Some(d) => {
                if d.name != m.name {
                    d.name = m.name.clone();
                    updates.push(Update::Rename { id: m.id.clone(), name: m.name.clone() });
                }
            }
            None => {
                let e = DeviceEntry { id: m.id.clone(), name: m.name.clone(), power_name: None, power_source: None, detect_silence_mute: false, alias: None, input_volume: None, tone_eq: None, noise_reduction: false };
                known.push(e.clone());
                updates.push(Update::Add(e));
            }
        }
    }
    // Learn which microphones belong to a headset a detector can see: the first (most trusted)
    // detector that reports a matching powered-on headset becomes that microphone's detector.
    for d in known.iter_mut() {
        if d.power_source.is_none() && mics.iter().any(|m| m.id == d.id) {
            for (src, list) in &sources {
                if let Some(h) = list.iter().flatten().find(|h| presence::names_match(&d.name, h)) {
                    d.power_name = Some(h.clone());
                    d.power_source = Some((*src).to_string());
                    updates.push(Update::Learn { id: d.id.clone(), power_name: h.clone(), source: (*src).to_string() });
                    break;
                }
            }
        }
    }

    // Is this device's headset switched on? None = no usable power information: trust Windows.
    let power_of = |d: &DeviceEntry| -> Option<bool> {
        let (name, src) = (d.power_name.as_ref()?, d.power_source.as_deref()?);
        let list = sources.iter().find(|(s, _)| *s == src)?.1.as_ref()?;
        Some(list.iter().any(|h| h == name))
    };
    let states: Vec<(&DeviceEntry, Option<bool>)> = known.iter().map(|d| (d, power_of(d))).collect();
    let powered: Option<Vec<String>> = if states.iter().any(|(_, p)| p.is_some()) {
        Some(states.iter().filter(|(_, p)| *p == Some(true)).filter_map(|(d, _)| d.power_name.clone()).collect())
    } else {
        None
    };

    let rows: Vec<Row> = states
        .iter()
        .map(|(d, p)| {
            let connected = mics.iter().any(|m| m.id == d.id);
            let battery = d
                .power_name
                .as_ref()
                .and_then(|n| bh.as_ref().ok()?.iter().find(|x| &x.name == n)?.percent);
            Row {
                id: d.id.clone(),
                name: d.name.clone(),
                connected,
                available: connected && p.unwrap_or(true),
                has_power_detector: p.is_some(),
                battery,
            }
        })
        .collect();

    let target = rows.iter().find(|r| r.available).map(|r| r.id.clone());
    let snap = Snapshot { devices: rows, default_id: None, auto_switch: cfg.auto_switch, last_switch: None, powered };
    (snap, updates, target)
}
