ts is all vibecoded btw

# BT Bridge (formerly A2DP Audio Sink)

<p align="center">
  <img src="assets/icon.png" alt="BT Bridge Hi-Res Node icon" width="128" />
</p>

A lightweight, fast Windows 11 system tray utility built with a **WinUI 3 Fluent Design** frontend and a **Rust** Bluetooth audio backend that turns your PC into a Hi-Res Bluetooth A2DP receiver — **no helper app required on your phone**.

## Screenshots

<p align="center">
  <img src="assets/screenshots/devices-audio.png" alt="BT Bridge Devices & Audio view with live AVRCP 1.6 album art and LDAC streaming" width="760" />
  <br />
  <sub><b>Devices &amp; Audio</b> — Live AVRCP 1.6 Cover Art, fast media controls, hybrid stack selection, and Sony LDAC negotiation</sub>
</p>

<table>
  <tr>
    <td width="50%" align="center" valign="top">
      <img src="assets/screenshots/hardware-system.png" alt="BT Bridge Hardware & System settings with Mica backdrop and Audio Output Gain slider" width="100%" />
      <br />
      <sub><b>Hardware &amp; System</b> — WinUSB dongle management, Windows Light/Dark theme + Mica/Acrylic backdrops, and live Audio Output Gain</sub>
    </td>
    <td width="50%" align="center" valign="top">
      <img src="assets/screenshots/debug-status.png" alt="BT Bridge Debug & Status page showing 990 kbps 96 kHz LDAC telemetry and live event log" width="100%" />
      <br />
      <sub><b>Debug &amp; Status</b> — Real-time LDAC 990 kbps / 96 kHz telemetry, peak meter, sync health, and live session log</sub>
    </td>
  </tr>
</table>

## Features

- **Bidirectional Connection (PC ↔ Phone)**:
  - Click **Connect** from the system tray or **BT Bridge** window to pull audio from your paired phone to your PC.
  - Leave **Allow Phone → PC Connect** enabled and your phone can initiate playback to your PC anytime BT Bridge is running.
- **Quick Disconnect**:
  - One-click **Quick Disconnect** right at the top of the tray right-click menu (and **Disconnect** on the main page) with a cooldown so your phone cleanly pauses instead of immediately reconnecting.
- **Per-Device Codec Selection (Hybrid Backend)**:
  - **Windows Native (Default)**: Uses your PC's built-in Bluetooth adapter (`BthA2dp.sys` Sink — Windows natively restricts its built-in A2DP Sink driver to **SBC**).
  - **WinUSB 2nd Dongle (Custom Stack)**: Plug in a second USB Bluetooth dongle bound to WinUSB to unlock per-device **Sony LDAC** (`44.1 / 48 / 88.2 / 96 kHz`), **aptX HD (24-bit)**, **aptX (Classic)**, **AAC-LC**, or **SBC** decoding with automatic live renegotiation when switching codecs.
- **Seamless Windows Speaker Switching & Adjustable Gain**:
  - A dedicated non-blocking WASAPI render thread automatically follows your active Windows default playback device whenever you switch speakers or headphones, without restarting the app or Bluetooth.
  - Adjustable **Audio Output Gain (WinUSB)** slider (`-24 dB` to `+6 dB`, default `-9 dB`) lets you fine-tune Bluetooth phone loudness live relative to the rest of Windows.
- **AVRCP 1.6 Media Controls, Album Art & Volume Sync (Offline Only)**:
  - Relays live phone track Title, Artist, Album, playback status, and **Cover Art** (via AVRCP 1.6 BIP/OBEX over L2CAP ERTM or Windows Native SMTC) to both the **Now Playing** card and Windows SMTC overlay.
  - Low-latency transport controls (`Play/Pause/Next/Prev`) send AVRCP pass-through commands directly over WinUSB with immediate WASAPI buffer flush.
  - Bidirectional Absolute Volume sync (**Sync PC & Phone Volume (AVRCP)**) keeps Windows master volume and phone Bluetooth volume synchronized in both directions.
- **Windows 11 Fluent Design UI & Live Telemetry**:
  - Collapsible left `NavigationView` sidebar, automatic Windows Light/Dark theme following, and selectable backdrops (**Mica**, **Mica Alt**, **Desktop Acrylic (Blur)**).
  - Live **Debug & Status** page showing active codec, real-time bitrate (`kbps`), sample rate, packet rate, peak dBFS meter, decoder sync lock, dropped frames, WASAPI/dongle info, rolling session log, and one-click **Copy Diagnostics**.
- **Optional Call Microphone Passthrough (HFP)**:
  - Per-device toggle to route your PC microphone to phone calls via Windows' Hands-Free Profile (`PhoneLineTransportDevice`), enabled via optional Sparse Package registration in the installer.

## What's New in v0.3.1

- **Restored Keyboard Media Keys & Windows Quick Settings SMTC**: Added a hidden top-level Win32 SMTC host window (`bridge-smtc-hwnd`) inside `a2dp-audio-sink-core.exe --bridge` and filtered out own-process SMTC sessions so hardware media keys (`Play/Pause`, `Next`, `Prev`) and the Windows 11 Quick Settings media tile work natively in WinUI 3 mode.
- **Desktop & Taskbar Icon Cache Fix**: Wrote `bt_bridge_icon.ico`, refreshed Explorer via `SHChangeNotify`, updated existing Desktop shortcuts on silent upgrades, and explicitly applied Win32 `WM_SETICON` (`ICON_BIG` / `ICON_SMALL`) in `MainWindow` so the new **Hi-Res Node** icon updates immediately on upgrade.

## What's New in v0.3.0

- **Rebranded to BT Bridge**: New **Hi-Res Node** icon design (`icon.svg` / `icon.png` / `icon.ico` + emerald active-link badge in `icon_connected.ico`), updated Bluetooth advertising name (`BT Bridge`), Start Menu / Desktop shortcuts, and installer branding (existing `%APPDATA%\A2DPAudioSink` config and pairing link keys are preserved).
- **Windows 11 WinUI 3 Fluent Redesign**:
  - Replaced legacy Win32 controls with a native .NET 8 / WinUI 3 (`Windows App SDK 1.7`) interface featuring a collapsible navigation sidebar, automatic Light/Dark system theme switching, and selectable **Mica / Mica Alt / Desktop Acrylic (Blur)** window backdrops.
- **Faster AVRCP Transport Response**:
  - Routed UI `Play/Pause/Next/Prev` directly to WinUSB AVRCP pass-through, tightened bridge wakeup and command tick polling, lowered WASAPI shared buffer to 35 ms (`8`-slot render queue), and flushed queued WASAPI audio immediately on pause/skip.
- **Live Debug & Status Page**:
  - Added real-time telemetry (`TelemetryInfo`) for codec, bitrate, sample rate, packet rate, audio peak meter, decoder sync lock, dropped frames, WASAPI/dongle hardware info, and live `WinUsbLogger` output.
- **AVRCP 1.6 Cover Art Capture**:
  - Added Cover Art SDP advertisement (`SupportedFeatures = 0x0381`), dynamic OBEX/BIP L2CAP PSM discovery, L2CAP ERTM + CRC-16 FCS negotiation, proactive BIP OBEX `CONNECT` + multi-chunk artwork fetch (`x-bt/img-thm` with `200×200` JPEG fallback), and late-thumbnail retries for Windows Native SMTC.
- **Adjustable Audio Output Gain**:
  - Added persistent `-24 dB` to `+6 dB` output gain control (default `-9 dB`) with live atomic WASAPI scaling and one-click Reset.

## What's New in v0.2.0

- **Sony LDAC Decoder**: Added MIT-licensed `libldacdec` C decoder supporting `44.1 / 48 / 88.2 / 96 kHz` stereo/mono and fragmented 990 kbps frames.
- **Fixed AAC-LC & aptX HD Audio**: Implemented bit-level RFC 3016 LATM parsing for AAC-LC, integrated bit-exact `libfreeaptx` (`aptx` + `aptx HD`), moved WASAPI playback onto a dedicated non-blocking thread, queued 8 USB bulk IN transfers, and stripped RTP padding.
- **Hot Speaker Output Switching & Live Codec Switching**: Automatically switches WASAPI playback endpoints every ~450 ms and renegotiates codec changes live.
- **AVRCP Absolute Volume & Realtek RTL8761B Auto Firmware Patching**: Advertises `AVRCP Target` Category 2 (`0x110C`) for bidirectional Absolute Volume sync and uploads matching DriverStore firmware (`0x8761` → `0x64CD`).

## Tested Hardware & Devices

- **OS**: Windows 11 x64
- **Phones**:
  - **Samsung Galaxy Z Fold8 Ultra**: Verified over WinUSB 2nd-dongle stack (**LDAC 96 kHz**, **aptX HD**, **aptX**, **AAC-LC**, **SBC**, AVRCP 1.6 track metadata & fast media controls, Cover Art SDP BIP PSM discovery, bidirectional Absolute Volume sync).
  - **Samsung Galaxy Z Fold6**: Verified with Windows Native A2DP (`AudioPlaybackConnection`).
- **WinUSB 2nd Dongle**:
  - **Realtek RTL8761B USB Bluetooth Dongle (`VID:0BDA PID:8771`)**: Tested end-to-end with automatic DriverStore firmware patching (`0x8761` → `0x64CD`), SSP/Just Works bonding, L2CAP (Basic + ERTM), SDP, AVDTP, and AVCTP/AVRCP.
- **Built-in Adapter (Windows Native Backend)**:
  - **Qualcomm FastConnect 7800 (`VID:0489 PID:E10A`)**: Supported via the **Windows Native** backend (keep its stock `BTHUSB` driver installed; do not replace it with WinUSB).

## Quick Start

1. Download `a2dp-audio-sink-setup.exe` (or standalone CLI/legacy core `a2dp-audio-sink.exe`) from [Releases](../../releases).
2. Run `a2dp-audio-sink-setup.exe` (requires [.NET 8 Desktop Runtime x64](https://dotnet.microsoft.com/en-us/download/dotnet/8.0) and [Windows App Runtime 1.7](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/downloads) if not already on Windows 11) and launch **BT Bridge** from the Start Menu or Desktop.
3. Pair your phone with Windows via **Settings → Bluetooth & devices** (or to **BT Bridge** when using the WinUSB 2nd dongle).
4. Select your phone in the tray menu or **Devices & Audio** page and click **Connect** (or connect directly from your phone's Bluetooth menu while BT Bridge is running).

## Optional: Using a 2nd USB Dongle for LDAC / aptX HD / aptX / AAC, AVRCP & Volume Sync

Windows' built-in Bluetooth A2DP Sink driver (`BthA2dp.sys`) is restricted by Microsoft to **SBC** only and does not expose AVRCP track metadata, playback keys (`Play/Pause/Next/Previous`), or Absolute Volume for incoming phone streams.

Plug in a dedicated **second** USB Bluetooth Classic adapter (leaving your built-in Bluetooth adapter untouched for mice, keyboards, and headphones) and bind it to WinUSB to unlock the app's custom Bluetooth audio stack:

### Setup Steps
1. Plug in a secondary USB Bluetooth Classic adapter (such as a Realtek RTL8761B dongle).
2. Open [Zadig](https://zadig.akeo.ie/), enable **Options → List All Devices**, select the **secondary** USB Bluetooth dongle (never your PC's primary Wi-Fi/BT card), and replace its driver with **WinUSB**.
3. Open **Hardware & System** in **BT Bridge** (or click **Rescan Dongle** and **Pair / Listen**), confirm the status reads `WinUSB 2nd Dongle Ready`, and pair/connect to **BT Bridge** from your phone's Bluetooth settings.
4. Select your phone in **Devices & Audio**, set **Bluetooth Stack** to **WinUSB 2nd Dongle (Custom Stack)**, pick your preferred codec (`Auto (Best Available)`, `LDAC (Sony Hi-Res)`, `aptX HD (24-bit)`, `aptX (Classic)`, `AAC-LC`, or `SBC`), and click **Connect**.

## Optional: Microphone Passthrough for Phone Calls (HFP)

Windows gates `PhoneLineTransportDevice` behind a restricted capability (`phoneLineTransportManagement`) requiring package identity:

- Check **Register Sparse Package for Call Mic Passthrough** in the installer (accepts the UAC prompt to enable Developer Mode and register `AppxManifest.xml` externally).
- Toggle **Mic Passthrough for Calls (HFP)** per device in **Devices & Audio**.
- **Note**: If Microsoft *Phone Link* is actively paired to the same phone for calls, Phone Link may claim exclusive ownership of the Bluetooth Hands-Free transport line. A2DP music streaming continues normally regardless of HFP status.

## Building from Source

Prerequisites:
- [Rust](https://rustup.rs/) (stable MSVC toolchain `x86_64-pc-windows-msvc`) + Visual Studio C++ Build Tools (`cl.exe` for C codec decoders)
- [.NET 8 SDK](https://dotnet.microsoft.com/en-us/download/dotnet/8.0) (for building the `ui-winui` WinUI 3 desktop frontend)
- Windows 10/11 SDK (`makeappx.exe` if building the Sparse Package MSIX)

```powershell
# Run all unit tests
cargo test --workspace

# Build icons, Rust core, WinUI 3 UI, Sparse MSIX, and standalone installer into dist/
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
```

## License

- Core application & installer: [MIT](LICENSE)
- Third-party vendored codec decoders:
  - [`libldacdec`](crates/sink-app/third_party/libldacdec/LICENSE): MIT License
  - [`libfreeaptx`](crates/sink-app/third_party/freeaptx/freeaptx.h): LGPL-2.1+
