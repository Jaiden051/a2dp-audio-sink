ts is all vibecoded btw

# A2DP Audio Sink for Windows

<p align="center">
  <img src="assets/icon.png" alt="A2DP Audio Sink monochrome icon" width="128" />
</p>

A lightweight, fast Windows system tray utility written in Rust that turns your PC into a Bluetooth A2DP audio receiver — **no helper app required on your phone**.

## Features

- **Bidirectional Connection (PC ↔ Phone)**:
  - Click **Connect** from the tray or control window to pull audio from your paired phone to your PC (`AudioPlaybackConnection`).
  - Leave **Allow Phone -> PC Connect** enabled and your phone can initiate playback to your PC anytime the app is running.
- **Quick Disconnect**:
  - One-click **Quick Disconnect** right at the top of the tray right-click menu (and in the main window) with a brief cooldown so your phone cleanly pauses rather than immediately reconnecting.
- **Native Windows Media Relay (SMTC / AVRCP, Offline Only)**:
  - Relays phone track title, artist, album, and playback status to Windows so hardware media keys (Play/Pause/Next/Previous) control your phone natively.
  - Displays offline album artwork when provided by the Windows media session (zero online lookups).
- **Per-Device Codec Selection (Hybrid Backend)**:
  - **Windows Native (Default)**: Uses your PC's built-in Bluetooth adapter (`BthA2dp.sys` Sink — Windows natively restricts its built-in A2DP Sink driver to **SBC**).
  - **WinUSB 2nd Dongle (Optional)**: Plug in a second USB Bluetooth dongle bound to WinUSB to unlock per-device **aptX HD (24-bit)**, **aptX**, **AAC-LC**, or **SBC** decoding routed directly to your default Windows audio output via WASAPI.
- **Optional Call Microphone Passthrough (HFP)**:
  - Per-device toggle to route your PC microphone to phone calls via Windows' Hands-Free Profile (`PhoneLineTransportDevice`), enabled via an optional Sparse Package registration in the installer.
- **Start on Windows Boot & Native Installer**:
  - Lightweight flat black-and-white Win32 UI (no Electron, no WebView, no gradients) + standalone `a2dp-audio-sink-setup.exe` installer and uninstaller.

## Quick Start

1. Pair your phone with Windows via **Settings → Bluetooth & devices** (no phone app needed).
2. Download `a2dp-audio-sink-setup.exe` (or standalone `a2dp-audio-sink.exe`) from [Releases](../../releases).
3. Run `a2dp-audio-sink-setup.exe` and launch **A2DP Audio Sink** from the Start Menu or Desktop.
4. Select your phone in the tray menu or control window and click **Connect** (or connect directly from your phone's Bluetooth menu while the app is running).

## Optional: Using a 2nd USB Dongle for aptX HD / aptX / AAC, AVRCP Media Keys & Volume Sync

Windows' built-in Bluetooth A2DP Sink driver (`BthA2dp.sys`) is restricted by Microsoft to **SBC** only and does not expose AVRCP track metadata or playback keys (`Play/Pause/Next/Previous`) for incoming phone streams.

Plug in a dedicated **second** USB Bluetooth Classic adapter (leaving your built-in Bluetooth adapter untouched for mice, keyboards, and headphones) and bind it to WinUSB to unlock the app's full custom Bluetooth audio stack:

- **Codecs**: Per-device **aptX HD (24-bit)**, **aptX**, **AAC-LC**, or **SBC** routed to your default Windows audio output via WASAPI.
- **AVRCP 1.6 Media Controls & Now Playing**: Displays live track Title, Artist, and Album (offline only) and publishes a native Windows SMTC session so hardware keyboard media keys and UI controls work seamlessly.
- **Bidirectional Absolute Volume Sync**: Keeps your PC master volume and your phone's Bluetooth volume synchronized in both directions (`Sync PC & Phone Volume (AVRCP)`).

### Setup Steps
1. Plug in a secondary USB Bluetooth Classic adapter.
2. Open [Zadig](https://zadig.akeo.ie/), enable **Options → List All Devices**, select the **secondary** USB Bluetooth dongle (never your PC's primary Wi-Fi/BT card unless you intend to dedicate it), and replace its driver with **WinUSB**.
3. Click **Rescan** in **A2DP Audio Sink**, confirm the bottom status reads `WinUSB Ready: ...`, click **Pair / Listen**, and pair/connect to **A2DP Audio Sink** from your phone's Bluetooth settings.
4. Once paired, select the phone in **A2DP Audio Sink**, set **Backend** to **WinUSB 2nd Dongle (Custom Stack)**, pick your preferred codec (`Auto (Best Available)`, `aptX HD`, `aptX`, `AAC-LC`, or `SBC`), and click **Connect**.

## Optional: Microphone Passthrough for Phone Calls (HFP)

Windows gates `PhoneLineTransportDevice` behind a restricted capability (`phoneLineTransportManagement`) requiring package identity:

- Check **Register Sparse Package for Call Mic Passthrough** in the installer (accepts the UAC prompt to enable Developer Mode and register `AppxManifest.xml` externally).
- Toggle **Mic Passthrough for Calls (HFP)** per device in the control window.
- **Note**: If Microsoft *Phone Link* is actively paired to the same phone for calls, Phone Link may claim exclusive ownership of the Bluetooth Hands-Free transport line. A2DP music streaming continues normally regardless of HFP status.

## Building from Source

Prerequisites:
- [Rust](https://rustup.rs/) (stable MSVC toolchain `x86_64-pc-windows-msvc`)
- Windows 10/11 SDK (`makeappx.exe` if building the Sparse Package MSIX)

```powershell
# Run all unit tests
cargo test --workspace

# Build release binaries + sparse MSIX + standalone installer into dist/
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
```

## License

[MIT](LICENSE)
