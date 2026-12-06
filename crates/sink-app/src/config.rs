use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackendKind {
    WindowsNative,
    WinUsbDongle,
}

impl Default for BackendKind {
    fn default() -> Self {
        Self::WindowsNative
    }
}

impl BackendKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::WindowsNative => "Windows Native (Built-in BT)",
            Self::WinUsbDongle => "WinUSB 2nd Dongle (Custom Stack)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreferredCodec {
    AutoBest,
    Ldac,
    AptxHd,
    Aptx,
    Aac,
    Sbc,
}

impl Default for PreferredCodec {
    fn default() -> Self {
        Self::AutoBest
    }
}

impl PreferredCodec {
    pub fn label(self) -> &'static str {
        match self {
            Self::AutoBest => "Auto (Best Available)",
            Self::Ldac => "LDAC (Sony Hi-Res)",
            Self::AptxHd => "aptX HD (24-bit)",
            Self::Aptx => "aptX (Classic)",
            Self::Aac => "AAC-LC",
            Self::Sbc => "SBC",
        }
    }

    pub const ALL: [PreferredCodec; 6] = [
        PreferredCodec::AutoBest,
        PreferredCodec::Ldac,
        PreferredCodec::AptxHd,
        PreferredCodec::Aptx,
        PreferredCodec::Aac,
        PreferredCodec::Sbc,
    ];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    pub id: String,
    pub mac_address: String,
    pub name: String,
    pub backend: BackendKind,
    pub preferred_codec: PreferredCodec,
    pub allow_incoming: bool,
    pub auto_connect: bool,
    pub mic_passthrough_hfp: bool,
    pub sync_volume: bool,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            mac_address: String::new(),
            name: String::from("Bluetooth Device"),
            backend: BackendKind::WindowsNative,
            preferred_codec: PreferredCodec::AutoBest,
            allow_incoming: true,
            auto_connect: false,
            mic_passthrough_hfp: false,
            sync_volume: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub start_on_boot: bool,
    pub output_gain_db: f32,
    pub last_selected_device_id: Option<String>,
    pub devices: HashMap<String, DeviceConfig>,
    pub winusb_link_keys: HashMap<String, String>,
}

pub fn clamp_output_gain_db(db: f32) -> f32 {
    db.clamp(-24.0, 6.0)
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            start_on_boot: false,
            output_gain_db: -9.0,
            last_selected_device_id: None,
            devices: HashMap::new(),
            winusb_link_keys: HashMap::new(),
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir());
        base.join("A2DPAudioSink").join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        Self::load_from(&path)
    }

    pub fn load_from(path: &PathBuf) -> Self {
        match fs::read_to_string(path) {
            Ok(data) => serde_json::from_str(&data).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &PathBuf) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        fs::write(path, json)
    }

    pub fn get_or_insert_device(&mut self, id: &str, name: &str, mac: &str) -> &mut DeviceConfig {
        let entry = self
            .devices
            .entry(id.to_string())
            .or_insert_with(|| DeviceConfig {
                id: id.to_string(),
                mac_address: mac.to_string(),
                name: name.to_string(),
                ..DeviceConfig::default()
            });
        if !name.is_empty() {
            entry.name = name.to_string();
        }
        if !mac.is_empty() {
            entry.mac_address = mac.to_string();
        }
        entry
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip() {
        let dir = std::env::temp_dir().join("a2dp_cfg_test");
        let path = dir.join("config.json");

        let mut cfg = AppConfig::default();
        cfg.start_on_boot = true;
        let dev = cfg.get_or_insert_device("dev-1", "Pixel Phone", "AA:BB:CC:DD:EE:FF");
        assert!(dev.sync_volume);
        dev.backend = BackendKind::WinUsbDongle;
        dev.preferred_codec = PreferredCodec::AptxHd;
        dev.mic_passthrough_hfp = true;
        dev.sync_volume = false;

        cfg.save_to(&path).expect("save");
        let loaded = AppConfig::load_from(&path);
        assert!(loaded.start_on_boot);
        let d = loaded.devices.get("dev-1").expect("device");
        assert_eq!(d.name, "Pixel Phone");
        assert_eq!(d.backend, BackendKind::WinUsbDongle);
        assert_eq!(d.preferred_codec, PreferredCodec::AptxHd);
        assert!(d.mic_passthrough_hfp);
        assert!(d.allow_incoming);
        assert!(!d.sync_volume);

        let _ = fs::remove_dir_all(&dir);
    }
}
