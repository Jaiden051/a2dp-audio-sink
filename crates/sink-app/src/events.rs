use crate::config::{AppConfig, BackendKind, PreferredCodec};
use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, Ordering};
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
}

impl Default for DongleInfo {
    fn default() -> Self {
        Self {
            detected: false,
            description: String::from("No WinUSB Bluetooth dongle detected"),
            active_codec: String::from("None"),
            synced_volume_pct: None,
        }
    }
}

#[derive(Debug)]
pub struct SharedState {
    pub config: AppConfig,
    pub devices: HashMap<String, DiscoveredDevice>,
    pub now_playing: NowPlayingInfo,
    pub dongle: DongleInfo,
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
            status_banner: String::from("Ready"),
            hfp_global_status: String::from("Checking package identity..."),
            ui_hwnd: 0,
        }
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
        let mut list: Vec<DiscoveredDevice> = self.devices.values().cloned().collect();
        // Include saved WinUSB-only or offline devices so user can still edit codec prefs
        for (id, cfg) in &self.config.devices {
            if !self.devices.contains_key(id) {
                list.push(DiscoveredDevice {
                    id: cfg.id.clone(),
                    name: cfg.name.clone(),
                    mac_address: cfg.mac_address.clone(),
                    container_id: String::new(),
                    is_present: false,
                    status: ConnectionStatus::Disconnected,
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

pub fn set_ui_hwnd(hwnd: isize) {
    UI_HWND.store(hwnd, Ordering::Release);
}

pub fn get_ui_hwnd() -> isize {
    UI_HWND.load(Ordering::Acquire)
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
    SetVolumeSync(bool),
    DisconnectAll,
    SendAvrcpPassThrough(u8),
}
