# Switchboard: guide for coding agents

Shared by Claude Code (via `CLAUDE.md`) and Codex. Public repository: never commit secrets, personal
paths, names, e-mail addresses or machine-specific data.

## What this is

A small, fast Rust tray tool for Windows 10/11. It keeps the **default microphone** on the best device
that is actually switched on, using a priority list. Built around a wireless headset whose USB dongle
keeps its audio endpoint alive even when the headset is off (HyperX Cloud III Wireless), plus a wired
fallback microphone (Razer Seiren V3 Mini). Per-user, no admin rights, small RAM and CPU footprint.

Repository: `https://github.com/bustrama/switchboard` (MIT, branch `main`). Releases are tags `v0.x.y`
with the Inno Setup installer attached.

## Features (see README for the user-facing list)

- Priority list with drag-to-reorder; headset power detection (HID dongle query, then HeadsetControl, then BatteryHub file).
- Taskbar pill widget, tray icon drawn in code, popups (card, menu, settings, per-app mixer).
- Per-app volume that is remembered; sound output follows the headset; mute feedback tones.
- Hardware mute buttons read over HID (HyperX dongle `03F0:05B7`, Razer `1532:056A`); a silence-based guess is experimental and off.
- Hold-key mode (default Right Ctrl): lowers other sound and silences other apps' capture sessions (experimental).
- Keep a microphone's Windows **input volume** pinned at a percentage (`input_volume`).
- **Compare** tab: records several microphones at once with beeps, plays each take back (`compare.rs`).
- Optional **tone correction** and **noise reduction** per microphone through Equalizer APO (`eapo.rs`).

## Layout

| File | Role |
|---|---|
| `src/main.rs` | Entry point, tao event loop, tray, wires everything |
| `src/engine.rs` | Background worker: polls devices, picks and sets the default mic, input-volume lock, calls `eapo::sync` |
| `src/devices.rs` | Core Audio enumeration, default-device switching (undocumented `IPolicyConfig`), capture volume |
| `src/presence.rs` | "Is the headset really on?" detection (HID / HeadsetControl / BatteryHub) |
| `src/hwmute.rs`, `src/mutewatch.rs` | Hardware mute over HID, mute feedback and level |
| `src/config.rs` | `%APPDATA%\Switchboard\config.toml` (serde/TOML); `DeviceEntry` holds per-microphone settings |
| `src/ui.rs` + `ui/app.html` | Popups as tao windows hosting WebView2 (wry). One embedded HTML page; views card/menu/settings/mixer. IPC: `window.ipc.postMessage` JSON with `c` = command; state pushed with `window.setState(...)`; Compare status with `window.setCmp(...)` |
| `src/widget.rs` | Taskbar pill, drawn in software |
| `src/icon.rs` | Tray icon, code-drawn 64x64 RGBA (stacked bands; no image assets) |
| `src/mixer.rs`, `src/output.rs`, `src/silence.rs`, `src/hotkey.rs` | Per-app volume, output follows headset, hold-key silencing, global key hook |
| `src/compare.rs` | WASAPI shared-mode capture of several mics at once, WAV in memory, `PlaySoundW` playback, `Beep` cues |
| `src/eapo.rs` | Writes `switchboard.txt` into Equalizer APO's config folder, copies the RNNoise plugin next to it |
| `installer/switchboard.iss` | Inno Setup script (per-user install) |

## Equalizer APO integration (non-obvious)

- Switchboard never installs Equalizer APO. The user installs it and attaches it to the microphone through its Configurator; the APO config folder (`%ProgramFiles%\EqualizerAPO\config`) is writable by normal users.
- `eapo::sync` writes `switchboard.txt` (`Device: <short name>`, optional `VSTPlugin`, `GraphicEQ`, `Preamp`) and makes `config.txt` `Include:` it. The stock config is replaced once; a backup is `config.txt.before-switchboard`.
- Order in a section: noise filter, then `GraphicEQ`, then `Preamp: -3 dB` (the boost raises the level, the trim brings it back to match the reference mic).
- **The audio service runs the APO as another account and cannot read the user's profile.** The RNNoise plugin (`rnnoise_mono.dll`, user supplies it in `%APPDATA%\Switchboard`, not bundled) is copied to the APO config folder as `switchboard_rnnoise_mono.dll`. Loading it from `%APPDATA%` silently does nothing.
- The default `tone_eq` curve (`eapo::DEFAULT_CURVE`) was measured to bring a Razer Seiren V3 Mini close to a HyperX Cloud III; it is per-microphone and editable in `config.toml`.
- Config changes made through the UI are picked up live; Equalizer APO reloads files without a reboot.

## Build, test, release

- Toolchain: Rust (edition 2024), crates `windows` 0.101, `tray-icon`, `tao`, `wry`, `hidapi`, `serde`, `toml`. Release profile: `opt-level = "s"`, LTO, strip, `panic = "abort"`.
- Stop the running app before rebuilding (the exe is locked): `Stop-Process -Name switchboard`.
- There is no automated test suite; verify by running the app, reading `%APPDATA%\Switchboard\switchboard.log` (UTC timestamps), and for UI changes loading `ui/app.html` in a browser with a stubbed `window.ipc` and `setState`.
- **Release builds** must remap paths so no personal paths end up in the binary:
  `RUSTFLAGS="--remap-path-prefix=<~/.cargo>=/cargo --remap-path-prefix=<~/.rustup>=/rustup --remap-path-prefix=<repo>=/src"`, then check the exe contains neither the Windows user name nor the repo path.
- Installer: `ISCC.exe installer\switchboard.iss` (Inno Setup 6) writes `dist\Switchboard-Setup-<version>.exe` (`dist/` is git-ignored). Bump the version in `Cargo.toml` (and `Cargo.lock`) and `installer/switchboard.iss`.
- Commit author is the GitHub noreply address, configured per repository. Push, tag and release only when the owner asks.

## Conventions

- Keep changes small; follow the module style (doc comment `//!` at the top of each file explaining the why).
- All slow I/O stays out of locks held by the UI or the engine loop.
- No silent fallbacks: log failures with `crate::log::line`.
- The UI is one HTML file embedded in the binary; keep it dependency-free.
- Hardware-specific behaviour (HID report formats) is documented in `hwmute.rs` and `presence.rs`.

## History

- 0.1.0 to 0.1.2: priority switching, headset power detection, taskbar widget, per-app volume, hold-key mode, mute feedback, HID mute detection, sound output follows the headset.
- 0.1.3: input-volume lock, stacked-bands tray icon, Compare tab, optional Equalizer APO tone correction and RNNoise noise reduction, microphone cards reorder only by their drag handle.
- 0.1.4: sound output moves every default role (calls included) with the headset, failed switches are retried, faster confirmation, stall logging.
- 0.1.5: fixed late headset on/off detection: queued HID reports from other programs' queries are dropped before asking.

## Ideas not built

- **Transcribe the other side of a Discord call**: capture Discord's output only (WASAPI process loopback), write it to a virtual audio cable (VB-Cable) and set that cable's output as the default microphone while a "transcribe" mode is on, so a dictation tool such as Claude's Quick Write listens to it. Needs a virtual-cable driver (admin install) and a visible "transcribing" indicator; the other party must know. Validate first without code by routing Discord's output to the cable by hand.
- DeepFilterNet3 noise filtering system-wide would need a virtual microphone as well (no VST wrapper exists).
- Give `switchboard.exe` its own file icon (the tray icon is drawn at runtime).
