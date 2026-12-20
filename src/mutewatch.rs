//! Notices when the active microphone becomes muted or unmuted and gives feedback.
//!
//! Two independent sources are watched, and the log says which one fired:
//! * the endpoint's own mute flag (`IAudioEndpointVolume`), which is what Windows and most mute
//!   buttons use, and
//! * for microphones where the user opted in, a quiet capture stream: a hardware button that
//!   mutes inside the device shows up as exact digital silence even though Windows reports
//!   nothing.

use std::{
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Media::Audio::{
            AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, Endpoints::IAudioEndpointVolume, IAudioCaptureClient,
            IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, PlaySoundW, SND_MEMORY, SND_SYNC,
            WAVEFORMATEX, eCapture, eConsole,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
    },
    core::PCWSTR,
};

use crate::engine::Shared;

/// Whether the active microphone is currently muted (for the tray icon and the taskbar widget).
pub static MUTED: AtomicBool = AtomicBool::new(false);
/// Peak input level 0..1 (as f32 bits), kept fresh while `LEVEL_WANTED` (the details card is open).
pub static LEVEL: AtomicU32 = AtomicU32::new(0);
pub static LEVEL_WANTED: AtomicBool = AtomicBool::new(false);

struct Stream {
    client: IAudioClient,
    cap: IAudioCaptureClient,
    fmt: *mut WAVEFORMATEX,
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            CoTaskMemFree(Some(self.fmt as *const _));
        }
    }
}

fn open_stream(dev: &IMMDevice) -> Option<Stream> {
    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).ok()?;
        let fmt = client.GetMixFormat().ok()?;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 10_000_000, 0, fmt, None).ok()?;
        let cap: IAudioCaptureClient = client.GetService().ok()?;
        client.Start().ok()?;
        Some(Stream { client, cap, fmt })
    }
}

/// Drain pending packets; returns (any non-zero sample, peak 0..1).
fn drain(s: &Stream) -> (bool, f32) {
    let mut heard = false;
    let mut peak = 0f32;
    unsafe {
        let block = { (*s.fmt).nBlockAlign } as usize;
        while s.cap.GetNextPacketSize().unwrap_or(0) > 0 {
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            if s.cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                break;
            }
            if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) == 0 && !data.is_null() {
                let bytes = std::slice::from_raw_parts(data as *const u8, frames as usize * block);
                if bytes.iter().any(|&b| b != 0) {
                    heard = true;
                    let bits = { (*s.fmt).wBitsPerSample };
                    if bits == 32 {
                        for c in bytes.chunks_exact(4) {
                            peak = peak.max(f32::from_le_bytes([c[0], c[1], c[2], c[3]]).abs());
                        }
                    } else if bits == 16 {
                        for c in bytes.chunks_exact(2) {
                            peak = peak.max((i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).abs());
                        }
                    }
                }
            }
            let _ = s.cap.ReleaseBuffer(frames);
        }
    }
    (heard, peak.min(1.0))
}

/// A short two-note chirp as a WAV image: falling for "muted", rising for "unmuted".
fn tones(muted: bool, volume: u8) -> Vec<u8> {
    const RATE: u32 = 24_000;
    let (a, b) = if muted { (700.0f32, 440.0f32) } else { (440.0f32, 700.0f32) };
    // Perceptually usable range: 0 % is silent, 1 % is already audible, 100 % is loud but not harsh.
    let amp = (0.12 + 0.68 * (volume.min(100) as f32 / 100.0)) * i16::MAX as f32;
    let note = (RATE as f32 * 0.075) as usize;
    let mut pcm: Vec<i16> = Vec::with_capacity(note * 2);
    for (idx, f) in [a, b].into_iter().enumerate() {
        for n in 0..note {
            let t = n as f32 / RATE as f32;
            // Raised-cosine fade in and out so it never clicks.
            let env = (std::f32::consts::PI * n as f32 / note as f32).sin().powi(2);
            let _ = idx;
            pcm.push((amp * env * (2.0 * std::f32::consts::PI * f * t).sin()) as i16);
        }
    }
    let data_len = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        w.extend_from_slice(&s.to_le_bytes());
    }
    w
}

fn play(muted: bool, volume: u8) {
    if volume == 0 {
        return;
    }
    thread::spawn(move || {
        let wav = tones(muted, volume);
        unsafe {
            let _ = PlaySoundW(PCWSTR(wav.as_ptr() as *const u16), None, SND_MEMORY | SND_SYNC);
        }
    });
}

/// Start the watcher thread. `notify` is called when the muted state changes.
pub fn spawn(cfg: Shared, notify: impl Fn(bool) + Send + 'static) {
    thread::spawn(move || {
        crate::devices::init_com();
        let en: IMMDeviceEnumerator = match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(e) => e,
            Err(e) => {
                crate::log::line(format!("mute watcher: {e}"));
                return;
            }
        };
        let mut current_id = String::new();
        let mut vol: Option<IAudioEndpointVolume> = None;
        let mut dev: Option<IMMDevice> = None;
        let mut stream: Option<Stream> = None;
        let mut stream_since = Instant::now();
        let mut last_sound = Instant::now();
        let mut last_heard = Instant::now();
        let mut reported = false;
        let mut retry_open = Instant::now();
        let mut quiet_logged = false;
        let mut peak_hold = 0f32;
        let mut peak_since = Instant::now();

        loop {
            thread::sleep(Duration::from_millis(30));
            let c = cfg.lock().unwrap().clone();

            // Follow the default microphone.
            let d = unsafe { en.GetDefaultAudioEndpoint(eCapture, eConsole) }.ok();
            let id = d
                .as_ref()
                .and_then(|d| unsafe { d.GetId().ok() })
                .and_then(|p| unsafe { p.to_string().ok() })
                .unwrap_or_default();
            if id != current_id {
                current_id = id.clone();
                vol = d.as_ref().and_then(|d| unsafe { d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok() });
                dev = d;
                stream = None;
                last_heard = Instant::now();
            }

            let endpoint_muted = vol.as_ref().and_then(|v| unsafe { v.GetMute().ok() }).map(|m| m.as_bool()).unwrap_or(false);

            // Quiet capture stream, only for opted-in devices.
            let wants_silence = c.devices.iter().any(|e| e.id == current_id && e.detect_silence_mute);
            let wants_stream = wants_silence || LEVEL_WANTED.load(Ordering::Relaxed);
            if wants_stream && stream.is_none() {
                if let Some(d) = &dev {
                    if Instant::now() >= retry_open {
                        stream = open_stream(d);
                        stream_since = Instant::now();
                        last_heard = Instant::now();
                        if stream.is_none() {
                            crate::log::line("silence watch: cannot open a capture stream on the default microphone");
                            retry_open = Instant::now() + Duration::from_secs(5);
                        } else if wants_silence {
                            crate::log::line("silence watch: listening on the default microphone");
                        }
                    }
                }
            } else if !wants_stream {
                stream = None;
            }
            let mut silent_muted = false;
            if let Some(s) = &stream {
                let (heard, peak) = drain(s);
                if heard {
                    last_heard = Instant::now();
                }
                if LEVEL_WANTED.load(Ordering::Relaxed) {
                    LEVEL.store(peak.to_bits(), Ordering::Relaxed);
                }
                // Diagnostics: note when the input goes completely quiet or comes back, with levels.
                peak_hold = peak_hold.max(peak);
                if wants_silence && peak_since.elapsed() >= Duration::from_millis(500) {
                    let quiet = peak_hold == 0.0;
                    if quiet != quiet_logged {
                        quiet_logged = quiet;
                        crate::log::line(format!("silence watch: input {} (peak {:.6})", if quiet { "exactly zero" } else { "has signal" }, peak_hold));
                    }
                    peak_hold = 0.0;
                    peak_since = Instant::now();
                }
                silent_muted = wants_silence && stream_since.elapsed() > Duration::from_millis(500)
                    && last_heard.elapsed() > Duration::from_millis(250);
            }

            let hw_muted = c.devices.iter().find(|e| e.id == current_id).map(|e| crate::hwmute::muted_for(&e.name)).unwrap_or(false);
            let muted = endpoint_muted || silent_muted || hw_muted;
            if muted != reported {
                reported = muted;
                MUTED.store(muted, Ordering::Relaxed);
                crate::log::line(format!(
                    "mic {} (source: {})",
                    if muted { "muted" } else { "unmuted" },
                    if endpoint_muted { "endpoint flag" } else if hw_muted { "hardware button" } else if silent_muted { "digital silence" } else { "cleared" }
                ));
                if c.feedback_enabled && last_sound.elapsed() > Duration::from_millis(250) {
                    last_sound = Instant::now();
                    play(muted, c.feedback_volume);
                }
                notify(muted);
            }
        }
    });
}
