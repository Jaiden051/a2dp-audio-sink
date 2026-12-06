use crate::config::{AppConfig, BackendKind, PreferredCodec};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_STATE_UPDATED: u32 = WM_APP + 1;
pub const WM_APP_SHOW_WINDOW: u32 = WM_APP + 99;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatus {
    Disconnected,
    Listening,
    Connecting,
    Connected,
    Cooldown,
}

impl ConnectionStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disconnected => "Disconnected",
            Self::Listening => "Ready (Phone -> PC)",
            Self::Connecting => "Connecting...",
            Self::Connected => "Connected",
            Self::Cooldown => "Disconnected (Cooldown)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub id: String,
    pub name: String,
    pub mac_address: String,
    pub container_id: String,
    pub is_present: bool,
    pub status: ConnectionStatus,
    pub connected_via_winusb: bool,
    pub active_codec: String,
    pub hfp_status: String,
    pub audio_signal_active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct NowPlayingInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub is_playing: bool,
    pub source_label: String,
    /// BGRA8 premultiplied or straight pixels for GDI bitmap rendering (width x height x 4)
    pub art_bgra: Option<(u32, u32, Vec<u8>)>,
    pub has_session: bool,
}

#[derive(Debug, Clone)]
pub struct DongleInfo {
    pub detected: bool,
    pub description: String,
    pub active_codec: String,
    pub synced_volume_pct: Option<u8>,
    pub connected_mac: Option<String>,
}

impl Default for DongleInfo {
    fn default() -> Self {
        Self {
            detected: false,
            description: String::from("No WinUSB Bluetooth dongle detected"),
            active_codec: String::from("None"),
            synced_volume_pct: None,
            connected_mac: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TelemetryInfo {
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
    pub recent_logs: Vec<String>,
}

impl Default for TelemetryInfo {
    fn default() -> Self {
        Self {
            backend: String::from("Idle"),
            codec: String::from("None"),
            sample_rate_hz: 0,
            bitrate_kbps: 0,
            packets_per_sec: 0,
            total_packets: 0,
            dropped_frames: 0,
            decoder_synced: false,
            peak_level: 0.0,
            wasapi_format: String::from("Not initialized"),
            dongle_vid_pid: String::from("None"),
            dongle_bd_addr: String::from("None"),
            avrcp_ready: false,
            recent_logs: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct SharedState {
    pub config: AppConfig,
    pub devices: HashMap<String, DiscoveredDevice>,
    pub now_playing: NowPlayingInfo,
    pub dongle: DongleInfo,
    pub telemetry: TelemetryInfo,
    pub status_banner: String,
    pub hfp_global_status: String,
    pub ui_hwnd: isize,
}

impl SharedState {
    pub fn new(config: AppConfig) -> Self {
        Self {
            config,
            devices: HashMap::new(),
            now_playing: NowPlayingInfo::default(),
            dongle: DongleInfo::default(),
            telemetry: TelemetryInfo::default(),
            status_banner: String::from("Ready"),
            hfp_global_status: String::from("Checking package identity..."),
            ui_hwnd: 0,
        }
    }

    pub fn push_debug_log(&mut self, line: String) {
        if self.telemetry.recent_logs.len() >= 40 {
            let drain = self.telemetry.recent_logs.len() - 39;
            self.telemetry.recent_logs.drain(0..drain);
        }
        self.telemetry.recent_logs.push(line);
    }

    pub fn any_connected(&self) -> bool {
        self.devices
            .values()
            .any(|d| d.status == ConnectionStatus::Connected)
    }

    pub fn connected_device_names(&self) -> Vec<String> {
        self.devices
            .values()
            .filter(|d| d.status == ConnectionStatus::Connected)
            .map(|d| d.name.clone())
            .collect()
    }

    pub fn ordered_devices(&self) -> Vec<DiscoveredDevice> {
        let mut seen_macs: HashSet<String> = HashSet::new();
        let mut list: Vec<DiscoveredDevice> = Vec::with_capacity(self.devices.len());
        for d in self.devices.values() {
            let norm = d.mac_address.trim().to_ascii_uppercase();
            if !norm.is_empty() {
                seen_macs.insert(norm);
            }
            list.push(d.clone());
        }
        // Include saved WinUSB-only or offline devices so user can still edit codec prefs,
        // deduplicating against live devices by MAC address.
        let mut saved: Vec<(&String, &crate::config::DeviceConfig)> =
            self.config.devices.iter().collect();
        saved.sort_by(|a, b| a.0.cmp(b.0));
        for (id, cfg) in saved {
            if self.devices.contains_key(id) {
                continue;
            }
            let norm = cfg.mac_address.trim().to_ascii_uppercase();
            if !norm.is_empty() && !seen_macs.insert(norm) {
                continue;
            }
            list.push(DiscoveredDevice {
                id: cfg.id.clone(),
                name: cfg.name.clone(),
                mac_address: cfg.mac_address.clone(),
                container_id: String::new(),
                is_present: false,
                status: ConnectionStatus::Disconnected,
                connected_via_winusb: false,
                active_codec: match cfg.backend {
                    BackendKind::WindowsNative => "SBC (Native)".into(),
                    BackendKind::WinUsbDongle => cfg.preferred_codec.label().into(),
                },
                hfp_status: if cfg.mic_passthrough_hfp {
                    "Standby".into()
                } else {
                    "Off".into()
                },
                audio_signal_active: false,
            });
        }
        list.sort_by(|a, b| {
            let ac = a.status == ConnectionStatus::Connected;
            let bc = b.status == ConnectionStatus::Connected;
            bc.cmp(&ac).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        list
    }
}

pub type AppStateHandle = Arc<Mutex<SharedState>>;

static UI_HWND: AtomicIsize = AtomicIsize::new(0);
static BRIDGE_WAKE_TX: Mutex<Option<Sender<()>>> = Mutex::new(None);

pub fn set_ui_hwnd(hwnd: isize) {
    UI_HWND.store(hwnd, Ordering::Release);
}

pub fn get_ui_hwnd() -> isize {
    UI_HWND.load(Ordering::Acquire)
}

pub fn set_bridge_wake(tx: Sender<()>) {
    *BRIDGE_WAKE_TX.lock().unwrap() = Some(tx);
}

pub fn clear_bridge_wake() {
    *BRIDGE_WAKE_TX.lock().unwrap() = None;
}

pub fn notify_ui(_state: &AppStateHandle) {
    let hwnd_raw = get_ui_hwnd();
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut core::ffi::c_void),
                WM_APP_STATE_UPDATED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
    if let Some(tx) = BRIDGE_WAKE_TX.lock().unwrap().as_ref() {
        let _ = tx.send(());
    }
}

#[derive(Debug, Clone)]
pub enum NativeCommand {
    Connect(String),
    RestartAudio(String),
    QuickDisconnectAll,
    DisconnectDevice(String),
    RefreshPolicies,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum MediaCommand {
    PlayPause,
    Play,
    Pause,
    Next,
    Previous,
    UpdateDongleMetadata {
        active: bool,
        title: String,
        artist: String,
        album: String,
        playing: bool,
        art_encoded: Option<Vec<u8>>,
    },
}

#[derive(Debug, Clone)]
pub enum HfpCommand {
    SyncDevice {
        device_id: String,
        container_id: String,
        enable: bool,
    },
    DisconnectAll,
}

#[derive(Debug, Clone)]
pub enum WinUsbCommand {
    Connect {
        device_id: String,
        mac_address: String,
        preferred_codec: PreferredCodec,
        sync_volume: bool,
    },
    Listen {
        preferred_codec: PreferredCodec,
        sync_volume: bool,
    },
    RescanDongle,
    RestartAudio,
    SetPreferredCodec(PreferredCodec),
    SetVolumeSync(bool),
    DisconnectAll,
    SendAvrcpPassThrough(u8),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DeviceConfig;

    #[test]
    fn ordered_devices_deduplicates_by_mac_preferring_live_entry() {
        let mut cfg = AppConfig::default();
        cfg.devices.insert(
            "old-pnp-id".into(),
            DeviceConfig {
                id: "old-pnp-id".into(),
                mac_address: "fc:6e:83:3f:da:01".into(),
                name: "Fold8".into(),
                ..Default::default()
            },
        );
        cfg.devices.insert(
            "new-pnp-id".into(),
            DeviceConfig {
                id: "new-pnp-id".into(),
                mac_address: "FC:6E:83:3F:DA:01".into(),
                name: "Fold8".into(),
                ..Default::default()
            },
        );
        cfg.devices.insert(
            "offline-only-id".into(),
            DeviceConfig {
                id: "offline-only-id".into(),
                mac_address: "AA:BB:CC:DD:EE:FF".into(),
                name: "Tablet".into(),
                ..Default::default()
            },
        );

        let mut st = SharedState::new(cfg);
        st.devices.insert(
            "new-pnp-id".into(),
            DiscoveredDevice {
                id: "new-pnp-id".into(),
                name: "Fold8".into(),
                mac_address: "FC:6E:83:3F:DA:01".into(),
                container_id: String::new(),
                is_present: true,
                status: ConnectionStatus::Connected,
                connected_via_winusb: true,
                active_codec: "aptX (WinUSB)".into(),
                hfp_status: "Off".into(),
                audio_signal_active: true,
            },
        );

        let ordered = st.ordered_devices();
        assert_eq!(ordered.len(), 2);
        assert_eq!(ordered[0].id, "new-pnp-id");
        assert_eq!(ordered[0].status, ConnectionStatus::Connected);
        assert_eq!(ordered[1].id, "offline-only-id");
        assert_eq!(ordered[1].status, ConnectionStatus::Disconnected);
    }
}
