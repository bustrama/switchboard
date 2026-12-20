# Switchboard

A small, fast Windows tray tool that keeps the right microphone selected.
Rank your microphones once; Switchboard makes the highest-ranked one that is *really on* the default
input, for every role (including Communications), within about a second.

Built for the classic annoyance: a wireless headset whose USB dongle stays visible to Windows after the
headset is switched off, so Windows keeps recording from a dead mic.

## Features

- **Priority list** with drag-to-reorder, in Settings and in the taskbar popup. The first available microphone wins.
- **Headset power detection**, in this order: live HID query of the dongle (HyperX Cloud III Wireless),
  [HeadsetControl](https://github.com/Sapd/HeadsetControl) if installed, then the BatteryHub status file.
  Each microphone learns which detector to trust the first time its headset is seen on.
- **Taskbar widget** next to the notification area showing the active microphone (green = top priority,
  cyan = fallback, red = muted). Hover for details, click for the popup (microphone priority on the right,
  per-app volume on the left), right-click for a menu. It slides aside for other taskbar widgets.
- **Per-app volume** that is remembered: set WhatsApp or anything else once and Switchboard re-applies it
  whenever that app starts playing sound.
- **Short names**: show microphones as full name, brand only, model only, or a short name you choose.
- **Sound follows the headset** (optional): when the headset turns on, playback moves to it; when it turns
  off, playback returns to the device you choose (or whatever was playing before).
- **Mute feedback**: a soft falling/rising tone (volume adjustable) and a red indicator when the active mic is
  muted or unmuted. Reads the Windows endpoint mute flag, and the hardware mute buttons of the HyperX Cloud III Wireless
  and Razer Seiren V3 Mini directly over HID (instant, exact). An experimental per-device option also
  guesses mute from digital silence, but quiet rooms and noise gates can fool it, so it is off by default.
- **While I hold a key** (default Right Ctrl), all optional:
  - lower music and other sound, with a switch per app (e.g. lower Spotify, leave Discord alone);
  - press a spare key (F13 to F24) for other apps, so you can bind it to their own push-to-mute
    (Discord: Settings, Keybinds, Push to Mute). A "Press it for me" button makes recording the key easy;
  - *experimental* silencing of other apps' capture sessions. On some systems Windows turns a single
    session mute into a mute of the whole microphone; Switchboard detects that, switches the option off
    and says so in the log. It is off by default.
- **Keep input volume**: pin a microphone's Windows input volume at a chosen percentage, so mics that
  record at different levels stay matched.
- **Compare microphones**: record several microphones at once (beeps mark the start and the end) and play
  each take back as often as you like, at its recorded level.
- **Tone correction and noise reduction** (optional, per microphone, needs
  [Equalizer APO](https://sourceforge.net/projects/equalizerapo/) installed on that microphone through its
  Configurator): Switchboard writes `switchboard.txt` in Equalizer APO's config folder with a `GraphicEQ`
  curve and, if you put the [RNNoise](https://github.com/werman/noise-suppression-for-voice) VST plugin
  `rnnoise_mono.dll` in `%APPDATA%\Switchboard`, a noise filter. The plugin is copied next to Equalizer APO's
  config because the audio service cannot read your profile. Off by default; Switchboard does not download anything.
- Settings are organised in tabs: Microphones, Compare, While I hold a key, Sound, General.
- Per-user, no admin rights, ~15 to 30 MB RAM, well under 1% of one core.

## Screenshots

The taskbar widget (next to the notification area):

![Taskbar widget](docs/widget.png)

| Taskbar popup | Hover card |
|---|---|
| ![Popup: per-app volume and microphone priority](docs/popup.png) | ![Hover card](docs/card.png) |

![Settings: While I hold a key](docs/settings-hold.png)

![Settings: Microphones](docs/settings-mics.png)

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
- Per-app volume and the experimental per-app muting use the Windows audio session API (`ISimpleAudioVolume`); mute state is persisted so a crash
  cannot leave an app muted: it is restored at next start and on uninstall.
- If you enable "also detect mute from silence" for a mic, Switchboard opens a quiet capture stream on it
  to look for digital silence. Audio is never stored or sent anywhere; nothing leaves your machine.
- HeadsetControl and BatteryHub are optional and not bundled.

## License

MIT
