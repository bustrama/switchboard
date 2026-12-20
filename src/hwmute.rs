//! Mute buttons that report themselves over HID.
//!
//! A hardware mute that happens inside a headset or microphone is invisible to Windows, and guessing
//! from digital silence is unreliable (quiet rooms and noise gates produce silence too). Some devices
//! do announce the button press on a HID interface; for those the state is exact and instant.
//! Observed reports (first byte is the report id):
//!   HyperX Cloud III Wireless dongle:  66 0a <1 = muted, 0 = unmuted> 01
//!   Razer Seiren V3 Mini:              05 11 <1 = muted, 0 = unmuted>

use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

struct Spec {
    vid: u16,
    pid: u16,
    page: u16,
    /// Lower-case fragment of the Windows microphone name this button belongs to.
    name_has: &'static str,
    parse: fn(&[u8]) -> Option<bool>,
    state: &'static AtomicBool,
}

static HYPERX: AtomicBool = AtomicBool::new(false);
static SEIREN: AtomicBool = AtomicBool::new(false);

fn parse_hyperx(d: &[u8]) -> Option<bool> {
    (d.len() >= 4 && d[0] == 0x66 && d[1] == 0x0a && d[3] == 0x01).then(|| d[2] == 1)
}

fn parse_razer(d: &[u8]) -> Option<bool> {
    (d.len() >= 3 && d[0] == 0x05 && d[1] == 0x11).then(|| d[2] == 1)
}

static SPECS: [Spec; 2] = [
    Spec { vid: 0x03F0, pid: 0x05B7, page: 0xFF13, name_has: "cloud iii", parse: parse_hyperx, state: &HYPERX },
    Spec { vid: 0x1532, pid: 0x056A, page: 0x000C, name_has: "seiren v3 mini", parse: parse_razer, state: &SEIREN },
];

/// True if the microphone with this Windows name has its hardware mute button engaged (as far as it
/// has told us since Switchboard started; devices start out assumed unmuted).
pub fn muted_for(name: &str) -> bool {
    let n = name.to_lowercase();
    SPECS.iter().any(|s| n.contains(s.name_has) && s.state.load(Ordering::Relaxed))
}

/// One listener thread per supported device.
pub fn spawn() {
    for spec in SPECS.iter() {
        thread::spawn(move || listen(spec));
    }
}

fn listen(spec: &'static Spec) {
    let mut api = match hidapi::HidApi::new() {
        Ok(a) => a,
        Err(e) => {
            crate::log::line(format!("hwmute: hid: {e}"));
            return;
        }
    };
    loop {
        let _ = api.refresh_devices();
        let info = api
            .device_list()
            .find(|d| d.vendor_id() == spec.vid && d.product_id() == spec.pid && d.usage_page() == spec.page)
            .cloned();
        if let Some(h) = info.and_then(|d| d.open_device(&api).ok()) {
            let mut buf = [0u8; 64];
            loop {
                match h.read_timeout(&mut buf, 250) {
                    Ok(0) => {}
                    Ok(n) => {
                        if let Some(m) = (spec.parse)(&buf[..n]) {
                            if spec.state.swap(m, Ordering::Relaxed) != m {
                                crate::log::line(format!("hardware mute button: {} {}", spec.name_has, if m { "muted" } else { "unmuted" }));
                            }
                        }
                    }
                    Err(_) => break, // unplugged or switched off
                }
            }
            spec.state.store(false, Ordering::Relaxed);
        }
        thread::sleep(Duration::from_secs(3));
    }
}
