use crate::autostart;
use crate::config::{BackendKind, DeviceConfig, PreferredCodec};
use crate::events::{
    clear_bridge_wake, set_bridge_wake, set_ui_hwnd, AppStateHandle, ConnectionStatus, HfpCommand,
    MediaCommand, NativeCommand, WinUsbCommand,
};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::io::{self, BufRead, Write};
use std::os::windows::ffi::OsStrExt;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW, PostQuitMessage,
    RegisterClassW, TranslateMessage, MSG, WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY, WNDCLASSW,
    WS_OVERLAPPEDWINDOW,
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeState {
    pub version: &'static str,
    pub selected_device_id: Option<String>,
    pub devices: Vec<BridgeDevice>,
    pub now_playing: BridgeNowPlaying,
    pub dongle: BridgeDongle,
    pub status_banner: String,
    pub hfp_global_status: String,
    pub start_on_boot: bool,
    pub output_gain_db: f32,
    pub any_connected: bool,
    pub telemetry: BridgeTelemetry,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeTelemetry {
    pub backend: String,
    pub codec: String,
    pub sample_rate_hz: u32,
    pub bitrate_kbps: u32,
    pub packets_per_sec: u32,
    pub total_packets: u64,
    pub dropped_frames: u64,
    pub decoder_synced: bool,
    pub peak_level: f32,
    pub wasapi_format: String,
    pub dongle_vid_pid: String,
    pub dongle_bd_addr: String,
    pub avrcp_ready: bool,
    pub connected_device: String,
    pub connected_mac: String,
    pub recent_logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDevice {
    pub id: String,
    pub name: String,
    pub mac_address: String,
    pub is_present: bool,
    pub status: &'static str,
    pub status_label: &'static str,
    pub connected_via_winusb: bool,
    pub active_codec: String,
    pub hfp_status: String,
    pub audio_signal_active: bool,
    pub backend: String,
    pub preferred_codec: String,
    pub allow_incoming: bool,
    pub auto_connect: bool,
    pub mic_passthrough_hfp: bool,
    pub sync_volume: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeNowPlaying {
    pub has_session: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub is_playing: bool,
    pub source_label: String,
    pub art_width: u32,
    pub art_height: u32,
    pub art_bgra_base64: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDongle {
    pub detected: bool,
    pub description: String,
    pub active_codec: String,
    pub synced_volume_pct: Option<u8>,
    pub connected_mac: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub enum BridgeCommand {
    Connect {
        #[serde(rename = "deviceId")]
        device_id: String,
    },
    DisconnectDevice {
        #[serde(rename = "deviceId")]
        device_id: String,
    },
    QuickDisconnectAll,
    RestartAudio {
        #[serde(rename = "deviceId")]
        device_id: Option<String>,
    },
    SelectDevice {
        #[serde(rename = "deviceId")]
        device_id: String,
    },
    SetBackend {
        #[serde(rename = "deviceId")]
        device_id: String,
        backend: String,
    },
    SetCodec {
        #[serde(rename = "deviceId")]
        device_id: String,
        codec: String,
    },
    SetAllowIncoming {
        #[serde(rename = "deviceId")]
        device_id: String,
        value: bool,
    },
    SetAutoConnect {
        #[serde(rename = "deviceId")]
        device_id: String,
        value: bool,
    },
    SetHfp {
        #[serde(rename = "deviceId")]
        device_id: String,
        value: bool,
    },
    SetSyncVolume {
        #[serde(rename = "deviceId")]
        device_id: String,
        value: bool,
    },
    RescanDongle,
    WinUsbListen,
    MediaPlayPause,
    MediaNext,
    MediaPrev,
    SetStartOnBoot {
        value: bool,
    },
    SetOutputGainDb {
        #[serde(rename = "gainDb")]
        gain_db: f32,
    },
    Shutdown,
}

fn backend_to_str(b: BackendKind) -> &'static str {
    match b {
        BackendKind::WindowsNative => "WindowsNative",
        BackendKind::WinUsbDongle => "WinUsbDongle",
    }
}

fn parse_backend(s: &str) -> BackendKind {
    match s {
        "WinUsbDongle" => BackendKind::WinUsbDongle,
        _ => BackendKind::WindowsNative,
    }
}

fn codec_to_str(c: PreferredCodec) -> &'static str {
    match c {
        PreferredCodec::AutoBest => "AutoBest",
        PreferredCodec::Ldac => "Ldac",
        PreferredCodec::AptxHd => "AptxHd",
        PreferredCodec::Aptx => "Aptx",
        PreferredCodec::Aac => "Aac",
        PreferredCodec::Sbc => "Sbc",
    }
}

fn parse_codec(s: &str) -> Option<PreferredCodec> {
    match s {
        "AutoBest" => Some(PreferredCodec::AutoBest),
        "Ldac" => Some(PreferredCodec::Ldac),
        "AptxHd" => Some(PreferredCodec::AptxHd),
        "Aptx" => Some(PreferredCodec::Aptx),
        "Aac" => Some(PreferredCodec::Aac),
        "Sbc" => Some(PreferredCodec::Sbc),
        _ => None,
    }
}

fn status_to_str(s: ConnectionStatus) -> &'static str {
    match s {
        ConnectionStatus::Disconnected => "Disconnected",
        ConnectionStatus::Listening => "Listening",
        ConnectionStatus::Connecting => "Connecting",
        ConnectionStatus::Connected => "Connected",
        ConnectionStatus::Cooldown => "Cooldown",
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = if chunk.len() > 1 { chunk[1] as usize } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as usize } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) & 0x3F] as char);
        out.push(TABLE[(triple >> 12) & 0x3F] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) & 0x3F] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple & 0x3F] as char
        } else {
            '='
        });
    }
    out
}

pub fn snapshot_bridge_state(state: &AppStateHandle) -> BridgeState {
    let g = state.lock().unwrap();
    let ordered = g.ordered_devices();
    let any_connected = g.any_connected();

    let selected_device_id = g
        .config
        .last_selected_device_id
        .as_ref()
        .filter(|id| ordered.iter().any(|d| &d.id == *id))
        .cloned()
        .or_else(|| ordered.first().map(|d| d.id.clone()));

    let (connected_device, connected_mac) = ordered
        .iter()
        .find(|d| d.status == ConnectionStatus::Connected)
        .map(|d| (d.name.clone(), d.mac_address.clone()))
        .unwrap_or_else(|| (String::from("None"), String::from("None")));

    let devices = ordered
        .into_iter()
        .map(|d| {
            let cfg = g.config.devices.get(&d.id).cloned().unwrap_or_default();
            BridgeDevice {
                id: d.id,
                name: d.name,
                mac_address: d.mac_address,
                is_present: d.is_present,
                status: status_to_str(d.status),
                status_label: d.status.label(),
                connected_via_winusb: d.connected_via_winusb,
                active_codec: d.active_codec,
                hfp_status: d.hfp_status,
                audio_signal_active: d.audio_signal_active,
                backend: backend_to_str(cfg.backend).to_string(),
                preferred_codec: codec_to_str(cfg.preferred_codec).to_string(),
                allow_incoming: cfg.allow_incoming,
                auto_connect: cfg.auto_connect,
                mic_passthrough_hfp: cfg.mic_passthrough_hfp,
                sync_volume: cfg.sync_volume,
            }
        })
        .collect();

    let (art_width, art_height, art_bgra_base64) = match &g.now_playing.art_bgra {
        Some((w, h, px)) if !px.is_empty() => (*w, *h, Some(encode_base64(px))),
        _ => (0, 0, None),
    };

    BridgeState {
        version: env!("CARGO_PKG_VERSION"),
        selected_device_id,
        devices,
        now_playing: BridgeNowPlaying {
            has_session: g.now_playing.has_session,
            title: g.now_playing.title.clone(),
            artist: g.now_playing.artist.clone(),
            album: g.now_playing.album.clone(),
            is_playing: g.now_playing.is_playing,
            source_label: g.now_playing.source_label.clone(),
            art_width,
            art_height,
            art_bgra_base64,
        },
        dongle: BridgeDongle {
            detected: g.dongle.detected,
            description: g.dongle.description.clone(),
            active_codec: g.dongle.active_codec.clone(),
            synced_volume_pct: g.dongle.synced_volume_pct,
            connected_mac: g.dongle.connected_mac.clone(),
        },
        status_banner: g.status_banner.clone(),
        hfp_global_status: g.hfp_global_status.clone(),
        start_on_boot: g.config.start_on_boot,
        output_gain_db: g.config.output_gain_db,
        any_connected,
        telemetry: BridgeTelemetry {
            backend: g.telemetry.backend.clone(),
            codec: g.telemetry.codec.clone(),
            sample_rate_hz: g.telemetry.sample_rate_hz,
            bitrate_kbps: g.telemetry.bitrate_kbps,
            packets_per_sec: g.telemetry.packets_per_sec,
            total_packets: g.telemetry.total_packets,
            dropped_frames: g.telemetry.dropped_frames,
            decoder_synced: g.telemetry.decoder_synced,
            peak_level: g.telemetry.peak_level,
            wasapi_format: g.telemetry.wasapi_format.clone(),
            dongle_vid_pid: g.telemetry.dongle_vid_pid.clone(),
            dongle_bd_addr: g.telemetry.dongle_bd_addr.clone(),
            avrcp_ready: g.telemetry.avrcp_ready,
            connected_device,
            connected_mac,
            recent_logs: g.telemetry.recent_logs.clone(),
        },
    }
}

fn save_device_change<F: FnOnce(&mut DeviceConfig)>(
    state: &AppStateHandle,
    device_id: &str,
    f: F,
) -> DeviceConfig {
    let mut g = state.lock().unwrap();
    let cfg = g.config.devices.entry(device_id.to_string()).or_default();
    if cfg.id.is_empty() {
        cfg.id = device_id.to_string();
    }
    f(cfg);
    let updated = cfg.clone();
    g.config.last_selected_device_id = Some(device_id.to_string());
    let _ = g.config.save();
    updated
}

unsafe extern "system" fn smtc_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn spawn_smtc_host_window() -> (isize, Option<std::thread::JoinHandle<()>>) {
    let (ready_tx, ready_rx) = mpsc::sync_channel::<isize>(1);
    let handle = std::thread::Builder::new()
        .name("bridge-smtc-hwnd".into())
        .spawn(move || unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = wide_z("BTBridgeSmtcHost");
            let title = wide_z("BT Bridge");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(smtc_host_wnd_proc),
                hInstance: HINSTANCE(hinst.0),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(cls.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                0,
                0,
                None,
                None,
                HINSTANCE(hinst.0),
                None,
            );
            let hwnd = match hwnd {
                Ok(h) => h,
                Err(_) => {
                    let _ = ready_tx.send(0);
                    return;
                }
            };
            let raw = hwnd.0 as isize;
            set_ui_hwnd(raw);
            let _ = ready_tx.send(raw);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            set_ui_hwnd(0);
        })
        .ok();

    let hwnd_raw = ready_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or(0);
    (hwnd_raw, handle)
}

pub fn run_bridge_loop(
    state: AppStateHandle,
    native_tx: Sender<NativeCommand>,
    media_tx: Sender<MediaCommand>,
    hfp_tx: Sender<HfpCommand>,
    winusb_tx: Sender<WinUsbCommand>,
) {
    let (smtc_hwnd, smtc_handle) = spawn_smtc_host_window();
    let (wake_tx, wake_rx) = mpsc::channel::<()>();
    set_bridge_wake(wake_tx.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let stop_pub = stop.clone();
    let state_pub = state.clone();

    let pub_handle = std::thread::Builder::new()
        .name("bridge-pub".into())
        .spawn(move || {
            let mut stdout = io::BufWriter::new(io::stdout());
            let mut last_json = String::new();
            let mut emit = || {
                let snap = snapshot_bridge_state(&state_pub);
                if let Ok(line) = serde_json::to_string(&snap) {
                    if line != last_json {
                        last_json = line.clone();
                        let _ = writeln!(stdout, "{line}");
                        let _ = stdout.flush();
                    }
                }
            };

            emit();
            let mut last_emit = Instant::now();
            let mut dirty = false;

            while !stop_pub.load(Ordering::Relaxed) {
                match wake_rx.recv_timeout(Duration::from_millis(15)) {
                    Ok(()) => {
                        dirty = true;
                        while wake_rx.try_recv().is_ok() {}
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if dirty && last_emit.elapsed() >= Duration::from_millis(15) {
                    dirty = false;
                    last_emit = Instant::now();
                    emit();
                }
            }
        })
        .ok();

    let stdin = io::stdin();
    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(cmd) = serde_json::from_str::<BridgeCommand>(trimmed) else {
            continue;
        };

        let should_exit = dispatch_command(
            cmd,
            &state,
            &native_tx,
            &media_tx,
            &hfp_tx,
            &winusb_tx,
        );
        let _ = wake_tx.send(());
        if should_exit {
            break;
        }
    }

    stop.store(true, Ordering::Relaxed);
    clear_bridge_wake();
    let _ = native_tx.send(NativeCommand::QuickDisconnectAll);
    let _ = winusb_tx.send(WinUsbCommand::DisconnectAll);
    let _ = hfp_tx.send(HfpCommand::DisconnectAll);
    std::thread::sleep(Duration::from_millis(120));
    if smtc_hwnd != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(smtc_hwnd as *mut core::ffi::c_void),
                WM_CLOSE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
    set_ui_hwnd(0);
    if let Some(h) = smtc_handle {
        let _ = h.join();
    }
    if let Some(h) = pub_handle {
        let _ = h.join();
    }
}

fn dispatch_command(
    cmd: BridgeCommand,
    state: &AppStateHandle,
    native_tx: &Sender<NativeCommand>,
    media_tx: &Sender<MediaCommand>,
    hfp_tx: &Sender<HfpCommand>,
    winusb_tx: &Sender<WinUsbCommand>,
) -> bool {
    match cmd {
        BridgeCommand::Connect { device_id } => {
            let (mut cfg, auto_switch_winusb) = {
                let g = state.lock().unwrap();
                let cfg = g.config.devices.get(&device_id).cloned().unwrap_or_default();
                let is_present = g.devices.get(&device_id).map(|d| d.is_present).unwrap_or(false);
                let should_auto = cfg.backend == BackendKind::WindowsNative
                    && g.dongle.detected
                    && !is_present;
                (cfg, should_auto)
            };
            if auto_switch_winusb {
                cfg = save_device_change(state, &device_id, |d| {
                    d.backend = BackendKind::WinUsbDongle;
                });
            }
            match cfg.backend {
                BackendKind::WindowsNative => {
                    let _ = native_tx.send(NativeCommand::Connect(device_id));
                }
                BackendKind::WinUsbDongle => {
                    let _ = winusb_tx.send(WinUsbCommand::Connect {
                        device_id,
                        mac_address: cfg.mac_address,
                        preferred_codec: cfg.preferred_codec,
                        sync_volume: cfg.sync_volume,
                    });
                }
            }
        }
        BridgeCommand::DisconnectDevice { device_id } => {
            let _ = native_tx.send(NativeCommand::DisconnectDevice(device_id));
            let _ = winusb_tx.send(WinUsbCommand::DisconnectAll);
        }
        BridgeCommand::QuickDisconnectAll => {
            let _ = native_tx.send(NativeCommand::QuickDisconnectAll);
            let _ = winusb_tx.send(WinUsbCommand::DisconnectAll);
            let _ = hfp_tx.send(HfpCommand::DisconnectAll);
        }
        BridgeCommand::RestartAudio { device_id } => {
            let (use_winusb, target_id) = {
                let g = state.lock().unwrap();
                let tid = device_id.or_else(|| {
                    g.devices
                        .values()
                        .find(|d| d.status == ConnectionStatus::Connected)
                        .map(|d| d.id.clone())
                });
                let via_winusb = g.dongle.connected_mac.is_some()
                    || tid.as_ref().is_some_and(|id| {
                        g.devices.get(id).is_some_and(|d| d.connected_via_winusb)
                            || g.config
                                .devices
                                .get(id)
                                .is_some_and(|c| c.backend == BackendKind::WinUsbDongle)
                    });
                (via_winusb, tid)
            };
            if use_winusb {
                let _ = winusb_tx.send(WinUsbCommand::RestartAudio);
            } else if let Some(sel_id) = target_id {
                let _ = native_tx.send(NativeCommand::RestartAudio(sel_id));
            }
        }
        BridgeCommand::SelectDevice { device_id } => {
            let mut g = state.lock().unwrap();
            g.config.last_selected_device_id = Some(device_id);
            let _ = g.config.save();
        }
        BridgeCommand::SetBackend { device_id, backend } => {
            let bk = parse_backend(&backend);
            let _ = save_device_change(state, &device_id, |d| d.backend = bk);
            let _ = native_tx.send(NativeCommand::RefreshPolicies);
        }
        BridgeCommand::SetCodec { device_id, codec } => {
            if let Some(pc) = parse_codec(&codec) {
                let _ = save_device_change(state, &device_id, |d| d.preferred_codec = pc);
                let _ = winusb_tx.send(WinUsbCommand::SetPreferredCodec(pc));
            }
        }
        BridgeCommand::SetAllowIncoming { device_id, value } => {
            let _ = save_device_change(state, &device_id, |d| d.allow_incoming = value);
            let _ = native_tx.send(NativeCommand::RefreshPolicies);
        }
        BridgeCommand::SetAutoConnect { device_id, value } => {
            let _ = save_device_change(state, &device_id, |d| d.auto_connect = value);
            let _ = native_tx.send(NativeCommand::RefreshPolicies);
        }
        BridgeCommand::SetHfp { device_id, value } => {
            let _ = save_device_change(state, &device_id, |d| d.mic_passthrough_hfp = value);
            let (cid, is_conn) = {
                let g = state.lock().unwrap();
                g.devices
                    .get(&device_id)
                    .map(|d| (d.container_id.clone(), d.status == ConnectionStatus::Connected))
                    .unwrap_or_default()
            };
            let _ = hfp_tx.send(HfpCommand::SyncDevice {
                device_id,
                container_id: cid,
                enable: value && is_conn,
            });
        }
        BridgeCommand::SetSyncVolume { device_id, value } => {
            let _ = save_device_change(state, &device_id, |d| d.sync_volume = value);
            let _ = winusb_tx.send(WinUsbCommand::SetVolumeSync(value));
        }
        BridgeCommand::RescanDongle => {
            let _ = winusb_tx.send(WinUsbCommand::RescanDongle);
        }
        BridgeCommand::WinUsbListen => {
            let cfg = {
                let g = state.lock().unwrap();
                g.config
                    .last_selected_device_id
                    .as_ref()
                    .and_then(|id| g.config.devices.get(id).cloned())
                    .unwrap_or_default()
            };
            let _ = winusb_tx.send(WinUsbCommand::Listen {
                preferred_codec: cfg.preferred_codec,
                sync_volume: cfg.sync_volume,
            });
        }
        BridgeCommand::MediaPlayPause => {
            let (winusb_active, is_playing) = {
                let g = state.lock().unwrap();
                (g.dongle.connected_mac.is_some(), g.now_playing.is_playing)
            };
            if winusb_active {
                let op = if is_playing { 0x46 } else { 0x44 };
                let _ = winusb_tx.send(WinUsbCommand::SendAvrcpPassThrough(op));
            } else {
                let _ = media_tx.send(MediaCommand::PlayPause);
            }
        }
        BridgeCommand::MediaNext => {
            let winusb_active = state.lock().unwrap().dongle.connected_mac.is_some();
            if winusb_active {
                let _ = winusb_tx.send(WinUsbCommand::SendAvrcpPassThrough(0x4B));
            } else {
                let _ = media_tx.send(MediaCommand::Next);
            }
        }
        BridgeCommand::MediaPrev => {
            let winusb_active = state.lock().unwrap().dongle.connected_mac.is_some();
            if winusb_active {
                let _ = winusb_tx.send(WinUsbCommand::SendAvrcpPassThrough(0x4C));
            } else {
                let _ = media_tx.send(MediaCommand::Previous);
            }
        }
        BridgeCommand::SetStartOnBoot { value } => {
            if autostart::set_start_on_boot(value).is_ok() {
                let mut g = state.lock().unwrap();
                g.config.start_on_boot = value;
                let _ = g.config.save();
            }
        }
        BridgeCommand::SetOutputGainDb { gain_db } => {
            let clamped = crate::config::clamp_output_gain_db(gain_db);
            crate::winusb_bt::audio_out::set_output_gain_db(clamped);
            let mut g = state.lock().unwrap();
            g.config.output_gain_db = clamped;
            let _ = g.config.save();
            drop(g);
            crate::events::notify_ui(state);
        }
        BridgeCommand::Shutdown => return true,
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::events::SharedState;
    use std::sync::Mutex;

    #[test]
    fn bridge_command_and_state_json_round_trip() {
        let cmd_json = r#"{"type":"SetCodec","deviceId":"dev-1","codec":"Ldac"}"#;
        let cmd: BridgeCommand = serde_json::from_str(cmd_json).expect("parse SetCodec");
        assert!(matches!(
            cmd,
            BridgeCommand::SetCodec { ref device_id, ref codec } if device_id == "dev-1" && codec == "Ldac"
        ));

        let gain_cmd: BridgeCommand =
            serde_json::from_str(r#"{"type":"SetOutputGainDb","gainDb":-3.0}"#)
                .expect("parse SetOutputGainDb");
        assert!(matches!(
            gain_cmd,
            BridgeCommand::SetOutputGainDb { gain_db } if (gain_db - (-3.0)).abs() < 1e-6
        ));

        let shutdown: BridgeCommand =
            serde_json::from_str(r#"{"type":"Shutdown"}"#).expect("parse Shutdown");
        assert!(matches!(shutdown, BridgeCommand::Shutdown));

        let mut cfg = AppConfig::default();
        cfg.get_or_insert_device("dev-1", "Galaxy", "11:22:33:44:55:66");
        let state = Arc::new(Mutex::new(SharedState::new(cfg)));
        let snap = snapshot_bridge_state(&state);
        let serialized = serde_json::to_string(&snap).expect("serialize BridgeState");
        assert!(serialized.contains("\"devices\":["));
        assert!(serialized.contains("\"telemetry\":{"));
        assert!(serialized.contains("\"outputGainDb\":-9.0"));
        assert!(serialized.contains("\"Galaxy\""));
        assert_eq!(encode_base64(&[1, 2, 3, 4]), "AQIDBA==");
    }
}
