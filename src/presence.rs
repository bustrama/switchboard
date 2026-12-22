//! "Is this headset really switched on?" detection.
//!
//! A wireless headset's USB dongle keeps its audio endpoints alive even when the headset is off,
//! so Windows alone cannot tell. [HeadsetControl](https://github.com/Sapd/HeadsetControl) talks
//! to the dongle over HID and only lists a device while the headset is connected. We run it as an
//! optional external helper (it is GPL-3.0, so it is never bundled here).

use std::{
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Find `headsetcontrol.exe`: explicit config path, then PATH, then a few known install spots.
pub fn find_headsetcontrol(configured: Option<&str>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = configured {
        candidates.push(PathBuf::from(p));
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|d| d.join("headsetcontrol.exe")));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        candidates.push(local.join("Programs").join("BatteryHub").join("headsetcontrol.exe"));
        candidates.push(local.join("Programs").join("HeadsetControl").join("headsetcontrol.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Names of the headsets HeadsetControl currently sees as connected (powered on).
/// `Err` means the helper failed to run or its output was not understood; callers must not treat
/// that as "all headsets are off".
pub fn connected_headsets(exe: &PathBuf) -> Result<Vec<String>, String> {
    let out = Command::new(exe)
        .args(["-o", "json"])
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("cannot run headsetcontrol: {e}"))?;
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("bad headsetcontrol output: {e}"))?;
    let devices = json
        .get("devices")
        .and_then(|d| d.as_array())
        .ok_or_else(|| "headsetcontrol output has no 'devices' list".to_string())?;
    Ok(devices
        .iter()
        .filter_map(|d| {
            d.get("device")
                .or_else(|| d.get("product"))
                .or_else(|| d.get("name"))
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        })
        .collect())
}

/// Does an endpoint's friendly name (e.g. "Microphone (HyperX Cloud III Wireless)") belong to the
/// headset HeadsetControl calls `headset` (e.g. "HyperX Cloud III Wireless")?
pub fn names_match(endpoint_name: &str, headset: &str) -> bool {
    let e = endpoint_name.to_lowercase();
    let h = headset.to_lowercase();
    !h.is_empty() && (e.contains(&h) || h.contains(&e))
}

/// One wireless device as published by BatteryHub.
pub struct BhDevice {
    pub name: String,
    pub connected: bool,
    pub percent: Option<u8>,
}

/// BatteryHub (and its predecessor Wireless-Device-Battery-Monitor) publishes the state of wireless
/// devices, read from their USB receivers over HID, in `%LOCALAPPDATA%\WirelessBattery\status.json`.
/// It refreshes about once a minute, so it is good for battery levels and for learning devices but
/// too slow to be the live power signal. `Err` when the file is missing or stale.
pub fn batteryhub_devices() -> Result<Vec<BhDevice>, String> {
    let dir = std::env::var_os("LOCALAPPDATA").ok_or("no LOCALAPPDATA")?;
    let path = PathBuf::from(dir).join("WirelessBattery").join("status.json");
    let meta = std::fs::metadata(&path).map_err(|_| "BatteryHub status file not found".to_string())?;
    let age = meta.modified().ok().and_then(|m| m.elapsed().ok()).ok_or("cannot read status file age")?;
    if age.as_secs() > 180 {
        return Err("BatteryHub status file is stale (is BatteryHub running?)".into());
    }
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("bad BatteryHub status file: {e}"))?;
    let devices = json.get("devices").and_then(|d| d.as_array()).ok_or("BatteryHub status file has no 'devices' list")?;
    Ok(devices
        .iter()
        .filter_map(|d| {
            Some(BhDevice {
                name: d.get("name")?.as_str()?.to_owned(),
                connected: d.get("connected").and_then(|c| c.as_bool()).unwrap_or(false),
                percent: d.get("percent").and_then(|p| p.as_u64()).map(|p| p.min(100) as u8),
            })
        })
        .collect())
}
/// Live power state of a HyperX Cloud III Wireless, asked straight from its USB dongle over HID
/// (vendor collection 0xff13, query `66 82`, answer `66 82 01` = headset connected, `00` = off).
/// Answers within a fraction of a second, unlike BatteryHub's status file. Returns the headset's
/// name when it is on, an empty list when it is off, `Err` when no such dongle is present.
pub fn hyperx_cloud3_connected() -> Result<Vec<String>, String> {
    use std::{cell::RefCell, time::{Duration, Instant}};
    thread_local! {
        static API: RefCell<Option<hidapi::HidApi>> = const { RefCell::new(None) };
        static DEV: RefCell<Option<hidapi::HidDevice>> = const { RefCell::new(None) };
        static NEXT_SEARCH: RefCell<Option<Instant>> = const { RefCell::new(None) };
    }
    const VID: u16 = 0x03f0;
    const PID: u16 = 0x05b7;

    API.with(|api_cell| DEV.with(|dev_cell| {
        let mut api_ref = api_cell.borrow_mut();
        let mut dev_ref = dev_cell.borrow_mut();
        if dev_ref.is_none() {
            // Looking for the dongle re-enumerates every HID device: do it at most every 5 s.
            let wait = NEXT_SEARCH.with(|n| n.borrow().is_some_and(|t| Instant::now() < t));
            if wait {
                return Err("HyperX Cloud III dongle not present".to_string());
            }
            NEXT_SEARCH.with(|n| *n.borrow_mut() = Some(Instant::now() + Duration::from_secs(5)));
            if api_ref.is_none() {
                *api_ref = Some(hidapi::HidApi::new().map_err(|e| e.to_string())?);
            }
            let api = api_ref.as_mut().unwrap();
            api.refresh_devices().map_err(|e| e.to_string())?;
            let info = api
                .device_list()
                .find(|d| d.vendor_id() == VID && d.product_id() == PID && d.usage_page() == 0xff13)
                .ok_or_else(|| "HyperX Cloud III dongle not present".to_string())?;
            *dev_ref = Some(info.open_device(api).map_err(|e| e.to_string())?);
        }
        let dev = dev_ref.as_ref().unwrap();
        let mut query = [0u8; 64];
        query[0] = 0x66;
        query[1] = 0x82;
        let result = (|| {
            // Windows queues every report of the dongle on this handle, including answers to other
            // programs' queries (BatteryHub, HeadsetControl, NGENUITY). Left there, the queue fills
            // and each poll reads an answer from long ago, so empty it before asking.
            let mut stale = [0u8; 64];
            for _ in 0..256 {
                if dev.read_timeout(&mut stale, 0).map_err(|e| e.to_string())? == 0 {
                    break;
                }
            }
            dev.write(&query).map_err(|e| e.to_string())?;
            let deadline = Instant::now() + Duration::from_millis(400);
            let mut buf = [0u8; 64];
            while Instant::now() < deadline {
                let n = dev.read_timeout(&mut buf, 100).map_err(|e| e.to_string())?;
                if n >= 3 && buf[0] == 0x66 && buf[1] == 0x82 {
                    return Ok(if buf[2] == 1 { vec!["HyperX Cloud III Wireless".to_string()] } else { vec![] });
                }
            }
            Err("no answer from HyperX Cloud III dongle".to_string())
        })();
        if result.is_err() {
            *dev_ref = None; // reopen next time (dongle may have been replugged)
        }
        result
    }))
}
