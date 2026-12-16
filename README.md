# StreamDock App Volume Mixer & Media Control

Native Rust `.sdPlugin` for **Mirabox Stream Dock** (tested on **Mirabox N3 / MBox-N3E**) providing per-application Windows audio mixing and media playback controls without conflicting with the vendor software.

## Features

- **Per-App Volume Mixer (`App Volume`)**
  - Control individual Windows audio sessions by process name (e.g. `discord.exe`, `spotify.exe`, `chrome.exe`, `яндекс музыка.exe`).
  - Special targets: `master` (default output endpoint) and `active_window` (follows the currently focused foreground window, including UWP apps).
  - Dynamic session discovery: newly launched or restarted apps are picked up automatically.
  - Smooth encoder rotation (`ticks * step`, clamped to `0.0..=1.0`) with queued rotation coalescing and press-to-mute (`dialDown` / `keyDown`).
- **Media Playback, Seek & Track Controls (SMTC + Media Key Fallback)**
  - `Play / Pause` — toggle playback; rotary knob supports timeline seek or track skipping.
  - `Previous Track` / `Next Track` — track navigation.
  - `Seek Backward` / `Seek Forward` — jump `-N` / `+N` seconds via Windows SMTC timeline (`TryChangePlaybackPositionAsync`) with optional `Arrow Left/Right` or `J/L` active-window fallback.
- **Dynamic Feedback & Property Inspector**
  - Live SVG icon + title updates via `setImage` and `setTitle`.
  - Framework-free HTML/JS Property Inspector (`pi/index.html`, `pi/media.html`) listing active audio and SMTC media sessions.
- **Isolated COM Threads & File Logging**
  - Windows Core Audio (`IMMDeviceEnumerator`, `IAudioEndpointVolume`, `IAudioSessionManager2`, `ISimpleAudioVolume`) and WinRT SMTC run on dedicated COM MTA threads isolated from `tokio` via `mpsc`/`oneshot` channels.
  - Logs written to `plugin.log` next to the binary (`DEBUG_RAW_WS=1` enables raw WebSocket JSON frame dumping).

## Project Structure

```text
src/
├── main.rs            # Entry point, CLI args, background UI refresh loop
├── logging.rs         # tracing + tracing-appender setup (plugin.log)
├── app.rs             # Event dispatcher bridging SDK events with audio/media backends
├── sdk/               # Stream Dock CLI parser, WebSocket client, events & commands
├── state/             # Per-context settings and render cache
├── ui/                # Base64 SVG indicator & title renderer
├── audio/             # AudioBackend trait + isolated Windows Core Audio COM backend
└── media/             # MediaBackend trait + Windows SMTC & SendInput fallback
plugin/
└── com.custom.appmixer.sdPlugin/
    ├── manifest.json
    ├── assets/
    └── pi/
scripts/
└── build-plugin.ps1   # Release build, bundle staging, and installation script
```

## Quick Install (Prebuilt Plugin)

A prebuilt Windows x64 binary is included in [`plugin/com.custom.appmixer.sdPlugin`](plugin/com.custom.appmixer.sdPlugin) (and packaged in [GitHub Releases](https://github.com/termitll/streamdock-appmixer/releases)).

1. Close **Stream Dock** completely (including from the system tray).
2. Copy `plugin/com.custom.appmixer.sdPlugin` into:
   ```text
   %APPDATA%\HotSpot\StreamDock\plugins\
   ```
   Or via PowerShell from the cloned repository:
   ```powershell
   Copy-Item -Recurse -Force ".\plugin\com.custom.appmixer.sdPlugin" "$env:APPDATA\HotSpot\StreamDock\plugins\"
   ```
3. Launch **Stream Dock** — actions appear under the **Audio** category on both **Knob** and **Key** tabs.

## Build & Install from Source (Windows)

Build, run tests, and stage the `.sdPlugin` bundle without installing:

```powershell
.\scripts\build-plugin.ps1 -NoInstall
```

Build and install into `%APPDATA%\HotSpot\StreamDock\plugins\com.custom.appmixer.sdPlugin` (closes & restarts Stream Dock automatically if running):

```powershell
.\scripts\build-plugin.ps1 -RestartStreamDock
```

## CLI Diagnostics

Inspect Master volume, foreground window match, active WASAPI audio sessions, and SMTC media sessions from the terminal:

```powershell
cargo run -- --test-audio
```
