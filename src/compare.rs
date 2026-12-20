//! Side-by-side microphone test: records several microphones at the same time, with beeps that
//! mark the start and the end, and plays each take back on demand (raw level, no normalising).

use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use windows::{
    Win32::{
        Media::Audio::{
            AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
            MMDeviceEnumerator, PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_PURGE,
        },
        System::{
            Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
            Diagnostics::Debug::Beep,
        },
    },
    core::PCWSTR,
};

struct Take {
    name: String,
    wav: Vec<u8>,
    secs: f32,
    rms_db: f32,
    peak_db: f32,
}

struct State {
    phase: &'static str, // idle | countdown | recording | done | error
    detail: String,
    secs: u32,
    started: Option<Instant>,
    takes: Vec<Take>,
    play_index: Option<usize>,
    play_until: Option<Instant>,
}

static ST: Mutex<State> = Mutex::new(State {
    phase: "idle",
    detail: String::new(),
    secs: 0,
    started: None,
    takes: Vec::new(),
    play_index: None,
    play_until: None,
});

fn lock() -> std::sync::MutexGuard<'static, State> {
    ST.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn status() -> Value {
    let s = lock();
    let elapsed = s.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
    let playing = match (s.play_index, s.play_until) {
        (Some(i), Some(u)) if Instant::now() < u => Some(i),
        _ => None,
    };
    json!({
        "phase": s.phase, "detail": s.detail, "secs": s.secs, "elapsed": elapsed, "playing": playing,
        "takes": s.takes.iter().map(|t| json!({"name": t.name, "secs": t.secs, "rms": t.rms_db, "peak": t.peak_db})).collect::<Vec<_>>(),
    })
}

fn wav_bytes(rate: u32, x: &[f32]) -> Vec<u8> {
    let n = (x.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + n as usize);
    b.extend(b"RIFF");
    b.extend((36 + n).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * 2).to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(n.to_le_bytes());
    for v in x {
        b.extend(((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    b
}

fn db(v: f32) -> f32 {
    if v <= 1e-9 { -120.0 } else { (20.0 * v.log10()).max(-120.0) }
}

/// Records `secs` seconds from one endpoint; returns (sample rate, mono samples).
fn capture(id: &str, secs: u32) -> Result<(u32, Vec<f32>), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
        let dev = en.GetDevice(PCWSTR(wide.as_ptr())).map_err(|e| e.to_string())?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
        let f = client.GetMixFormat().map_err(|e| e.to_string())?;
        let (rate, ch, bits, tag) = ((*f).nSamplesPerSec, ((*f).nChannels as usize).max(1), (*f).wBitsPerSample, (*f).wFormatTag);
        let float = tag == 3 || bits == 32;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 10_000_000, 0, f, None).map_err(|e| e.to_string())?;
        let cap: IAudioCaptureClient = client.GetService().map_err(|e| e.to_string())?;
        client.Start().map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(u64::from(secs)) {
            thread::sleep(Duration::from_millis(10));
            while cap.GetNextPacketSize().unwrap_or(0) > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                if cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                    break;
                }
                let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                for i in 0..frames as usize {
                    let mut s = 0f32;
                    if !silent {
                        for c in 0..ch {
                            s += if float { *(data as *const f32).add(i * ch + c) } else { f32::from(*(data as *const i16).add(i * ch + c)) / 32768.0 };
                        }
                    }
                    out.push(s / ch as f32);
                }
                let _ = cap.ReleaseBuffer(frames);
            }
        }
        let _ = client.Stop();
        Ok((rate, out))
    }
}

/// Starts a take: 3 short beeps and 1 long beep, the recording, then 2 short beeps.
pub fn start(mics: Vec<(String, String)>, secs: u32) {
    {
        let mut s = lock();
        if matches!(s.phase, "countdown" | "recording") || mics.is_empty() {
            return;
        }
        s.phase = "countdown";
        s.detail = "Get ready".into();
        s.secs = secs;
        s.started = None;
        s.takes.clear();
        s.play_index = None;
    }
    stop_playback();
    thread::spawn(move || {
        for _ in 0..3 {
            unsafe {
                let _ = Beep(880, 150);
            }
            thread::sleep(Duration::from_millis(850));
        }
        unsafe {
            let _ = Beep(1320, 500);
        }
        {
            let mut s = lock();
            s.phase = "recording";
            s.started = Some(Instant::now());
        }
        let handles: Vec<_> = mics
            .iter()
            .map(|(id, _)| {
                let id = id.clone();
                thread::spawn(move || capture(&id, secs))
            })
            .collect();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("capture thread crashed".into()))).collect();
        unsafe {
            let _ = Beep(660, 200);
            let _ = Beep(660, 200);
        }
        let mut s = lock();
        let mut failed = None;
        for ((_, name), r) in mics.iter().zip(results) {
            match r {
                Ok((rate, x)) => {
                    let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt();
                    let peak = x.iter().fold(0f32, |m, v| m.max(v.abs()));
                    s.takes.push(Take { name: name.clone(), wav: wav_bytes(rate, &x), secs: x.len() as f32 / rate as f32, rms_db: db(rms), peak_db: db(peak) });
                }
                Err(e) => failed = Some(format!("{name}: {e}")),
            }
        }
        match failed {
            Some(e) => {
                s.phase = "error";
                s.detail = e;
            }
            None => {
                s.phase = "done";
                s.detail.clear();
            }
        }
        s.started = None;
    });
}

pub fn play(i: usize) {
    let mut s = lock();
    let Some(t) = s.takes.get(i) else { return };
    let (ptr, secs) = (t.wav.as_ptr(), t.secs);
    unsafe {
        let _ = PlaySoundW(PCWSTR(ptr as *const u16), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
    s.play_index = Some(i);
    s.play_until = Some(Instant::now() + Duration::from_secs_f32(secs + 0.3));
}

pub fn stop_playback() {
    unsafe {
        let _ = PlaySoundW(PCWSTR::null(), None, SND_PURGE);
    }
    let mut s = lock();
    s.play_index = None;
    s.play_until = None;
}
