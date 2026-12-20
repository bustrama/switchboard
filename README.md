# Switchboard

A small, fast Windows tray tool that keeps the right microphone selected.
Rank your microphones once; Switchboard makes the highest-ranked one that is *really on* the default
input, for every role (including Communications), within about a second.

Built for the classic annoyance: a wireless headset whose USB dongle stays visible to Windows after the
headset is switched off, so Windows keeps recording from a dead mic.

## Features

- **Priority list** with drag-to-reorder. The first available microphone wins.
- **Headset power detection**, in this order: live HID query of the dongle (HyperX Cloud III Wireless),
  [HeadsetControl](https://github.com/Sapd/HeadsetControl) if installed, then the BatteryHub status file.
  Each microphone learns which detector to trust the first time its headset is seen on.
- **Taskbar pill** next to the notification area showing the active microphone (green = top priority,
  cyan = fallback, red = muted). Hover for details, click for settings, right-click for a menu.
- **Mute feedback**: a soft falling/rising tone and a red indicator when the active mic is muted or unmuted.
  Reads the Windows endpoint mute flag; per-device opt-in "detect hardware mute button" also watches for
  digital silence (for mics whose button mutes in firmware).
- **While I hold a key** (default Right Ctrl): mute the microphone for other apps already capturing
  (e.g. a Discord call) and lower background audio, restoring everything on release. Apps on the exempt
  lists are left alone.
- Per-user, no admin rights, ~15 MB RAM idle, well under 1% of one core.

## Install

Download `Switchboard-Setup-<version>.exe`, run it, done. Requires Windows 10/11 and the WebView2 runtime
(preinstalled on Windows 11). Or build from source:

```
cargo build --release
```

The installer script is `installer/switchboard.iss` (Inno Setup 6).

## Configuration

`%APPDATA%\Switchboard\config.toml` (edited by the settings window) and a log at
`%APPDATA%\Switchboard\switchboard.log`.

## How it works / privacy

- Switching uses the undocumented-but-stable `IPolicyConfig` COM interface, the same one Windows' own
  sound settings use.
- Per-app muting uses the Windows audio session API (`ISimpleAudioVolume`); state is persisted so a crash
  cannot leave an app muted: it is restored at next start and on uninstall.
- If you enable "detect hardware mute button" for a mic, Switchboard opens a quiet capture stream on it to
  look for digital silence. Audio is never stored or sent anywhere; nothing leaves your machine.
- HeadsetControl and BatteryHub are optional and not bundled.

## License

MIT
