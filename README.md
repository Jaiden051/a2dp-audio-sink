ts is all vibecoded btw

# A2DP Audio Sink for Windows

<p align="center">
  <img src="assets/icon.png" alt="A2DP Audio Sink monochrome icon" width="128" />
</p>

A lightweight, fast Windows system tray utility written in Rust that turns your PC into a Bluetooth A2DP audio receiver — **no helper app required on your phone**.

## Features

- **Bidirectional Connection (PC ↔ Phone)**:
  - Click **Connect** from the tray or control window to pull audio from your paired phone to your PC.
  - Leave **Allow Phone -> PC Connect** enabled and your phone can initiate playback to your PC anytime the app is running.
- **Quick Disconnect**:
  - One-click **Quick Disconnect** right at the top of the tray right-click menu (and **Disconnect** in the main window) with a brief cooldown so your phone cleanly pauses rather than immediately reconnecting.
- **Per-Device Codec Selection (Hybrid Backend)**:
  - **Windows Native (Default)**: Uses your PC's built-in Bluetooth adapter (`BthA2dp.sys` Sink — Windows natively restricts its built-in A2DP Sink driver to **SBC**).
  - **WinUSB 2nd Dongle (Custom Stack)**: Plug in a second USB Bluetooth dongle bound to WinUSB to unlock per-device **Sony LDAC** (`44.1 / 48 / 88.2 / 96 kHz`), **aptX HD (24-bit)**, **aptX**, **AAC-LC**, or **SBC** decoding with live codec renegotiation when switching codecs.
- **Seamless Windows Speaker Switching & Volume Matching**:
  - A dedicated non-blocking WASAPI render thread automatically follows your active Windows default playback device whenever you switch speakers/headphones, without restarting the app or Bluetooth.
  - Normalized output gain (`-9 dB`) keeps phone A2DP audio balanced alongside browser and system apps.
- **AVRCP 1.6 Media Controls & Bidirectional Volume Sync (Offline Only)**:
  - Relays live phone track Title, Artist, Album, and playback status to Windows SMTC so hardware keyboard media keys (`Play/Pause/Next/Prev`) and UI buttons control your phone directly (zero online lookups).
  - Bidirectional Absolute Volume sync (`Sync PC & Phone Volume (AVRCP)`) keeps PC master volume and your phone's Bluetooth volume synchronized in both directions.
- **Optional Call Microphone Passthrough (HFP)**:
  - Per-device toggle to route your PC microphone to phone calls via Windows' Hands-Free Profile (`PhoneLineTransportDevice`), enabled via an optional Sparse Package registration in the installer.
- **Monochrome Dark Mode UI & Native Installer**:
  - Lightweight flat monochrome Dark Mode Win32 UI (no Electron, no WebView, immersive Windows dark title bar, Start on Windows Boot) + standalone `a2dp-audio-sink-setup.exe` installer and uninstaller.

## What's New in v0.2.0

- **Sony LDAC Decoder**: Added MIT-licensed `libldacdec` C decoder supporting `44.1 / 48 / 88.2 / 96 kHz` stereo/mono and fragmented 990 kbps frames.
- **Fixed AAC-LC & aptX HD Audio**:
  - Implemented bit-level RFC 3016 LATM `AudioMuxElement` / `StreamMuxConfig` parsing for AAC-LC streams.
  - Replaced placeholder aptX decoder with bit-exact `libfreeaptx` (`aptx` + `aptx HD`), moved WASAPI playback onto a dedicated non-blocking `wasapi-render` thread, queued 8 USB bulk IN transfers, and added RTP padding stripping to eliminate aptX HD jitter/underwater artifacts.
- **Hot Speaker Output Switching**: Automatically detects Windows default render endpoint changes every ~450 ms and reopens WASAPI immediately on the new output device.
- **Live Codec Switching**: Changing the **Codec** dropdown immediately disconnects and reconnects an active WinUSB phone session to negotiate the newly selected codec.
- **AVRCP Absolute Volume & Control Fixes**: Advertises `AVRCP Target` Category 2 (`0x110C` / `SupportedFeatures = 0x0002`) for `0x110E` SDP searches so Android phones enable bidirectional Absolute Volume sync; applied `-9 dB` output trim for balanced loudness.
- **Realtek RTL8761B Auto Firmware Patching**: Automatically locates and uploads the matching RTL8761B firmware patch (`0x8761` -> `0x64CD`) from the Windows DriverStore on startup and begins listening as `A2DP Audio Sink`.
- **Monochrome Dark Mode UI & UX Fixes**: Dark-mode-only Win32 UI with Windows 11 dark title bar, eliminated dropdown/combobox flicker on focus, MAC-based device list deduplication, WinUSB `[Connected]` status protection, and WinUSB-aware **Restart** button routing.

## Tested Hardware & Devices

- **OS**: Windows 11 x64
- **Phones**:
  - **Samsung Galaxy Z Fold8 Ultra**: Verified over WinUSB 2nd-dongle stack (**LDAC**, **aptX HD**, **aptX**, **AAC-LC**, **SBC**, AVRCP 1.6 track metadata & media controls, bidirectional Absolute Volume sync).
  - **Samsung Galaxy Z Fold6**: Verified with Windows Native A2DP (`AudioPlaybackConnection`).
- **WinUSB 2nd Dongle**:
  - **Realtek RTL8761B USB Bluetooth Dongle (`VID:0BDA PID:8771`)**: Tested end-to-end with automatic DriverStore firmware patching (`0x8761` → `0x64CD`), SSP/Just Works bonding, L2CAP, SDP, AVDTP, and AVCTP/AVRCP.
- **Built-in Adapter (Windows Native Backend)**:
  - **Qualcomm FastConnect 7800 (`VID:0489 PID:E10A`)**: Supported via the **Windows Native** backend (keep its stock `BTHUSB` driver installed; do not replace it with WinUSB).

## Quick Start

1. Pair your phone with Windows via **Settings → Bluetooth & devices** (no phone app needed).
2. Download `a2dp-audio-sink-setup.exe` (or standalone `a2dp-audio-sink.exe`) from [Releases](../../releases).
3. Run `a2dp-audio-sink-setup.exe` and launch **A2DP Audio Sink** from the Start Menu or Desktop.
4. Select your phone in the tray menu or control window and click **Connect** (or connect directly from your phone's Bluetooth menu while the app is running).

## Optional: Using a 2nd USB Dongle for LDAC / aptX HD / aptX / AAC, AVRCP & Volume Sync

Windows' built-in Bluetooth A2DP Sink driver (`BthA2dp.sys`) is restricted by Microsoft to **SBC** only and does not expose AVRCP track metadata, playback keys (`Play/Pause/Next/Previous`), or Absolute Volume for incoming phone streams.

Plug in a dedicated **second** USB Bluetooth Classic adapter (leaving your built-in Bluetooth adapter untouched for mice, keyboards, and headphones) and bind it to WinUSB to unlock the app's custom Bluetooth audio stack:

### Setup Steps
1. Plug in a secondary USB Bluetooth Classic adapter (such as a Realtek RTL8761B dongle).
2. Open [Zadig](https://zadig.akeo.ie/), enable **Options → List All Devices**, select the **secondary** USB Bluetooth dongle (never your PC's primary Wi-Fi/BT card), and replace its driver with **WinUSB**.
3. Restart **A2DP Audio Sink** (or click **Rescan** and then **Pair / Listen**), confirm the bottom status reads `WinUSB Ready: ...`, and pair/connect to **A2DP Audio Sink** from your phone's Bluetooth settings.
4. Select your phone in **A2DP Audio Sink**, set **Backend** to **WinUSB 2nd Dongle (Custom Stack)**, pick your preferred codec (`Auto (Best Available)`, `LDAC (Sony Hi-Res)`, `aptX HD (24-bit)`, `aptX (Classic)`, `AAC-LC`, or `SBC`), and click **Connect**.

## Optional: Microphone Passthrough for Phone Calls (HFP)

Windows gates `PhoneLineTransportDevice` behind a restricted capability (`phoneLineTransportManagement`) requiring package identity:

- Check **Register Sparse Package for Call Mic Passthrough** in the installer (accepts the UAC prompt to enable Developer Mode and register `AppxManifest.xml` externally).
- Toggle **Mic Passthrough for Calls (HFP)** per device in the control window.
- **Note**: If Microsoft *Phone Link* is actively paired to the same phone for calls, Phone Link may claim exclusive ownership of the Bluetooth Hands-Free transport line. A2DP music streaming continues normally regardless of HFP status.

## Building from Source

Prerequisites:
- [Rust](https://rustup.rs/) (stable MSVC toolchain `x86_64-pc-windows-msvc`) + Visual Studio C++ Build Tools (`cl.exe` for C codec decoders)
- Windows 10/11 SDK (`makeappx.exe` if building the Sparse Package MSIX)

```powershell
# Run all unit tests
cargo test --workspace

# Build release binaries + sparse MSIX + standalone installer into dist/
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
```

## License

- Core application & installer: [MIT](LICENSE)
- Third-party vendored codec decoders:
  - [`libldacdec`](crates/sink-app/third_party/libldacdec/LICENSE): MIT License
  - [`libfreeaptx`](crates/sink-app/third_party/freeaptx/freeaptx.h): LGPL-2.1+
