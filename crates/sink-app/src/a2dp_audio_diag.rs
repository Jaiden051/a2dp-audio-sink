use windows::core::{GUID, Interface};
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

// PKEY_Device_FriendlyName: {A45C254E-DF1C-4EFD-8020-67D146A850E0}, 14
const PKEY_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

fn read_friendly_name(dev: &IMMDevice) -> String {
    unsafe {
        let Ok(store) = dev.OpenPropertyStore(STGM_READ) else {
            return String::new();
        };
        store
            .GetValue(&PKEY_FRIENDLY_NAME)
            .map(|pv| pv.to_string())
            .unwrap_or_default()
    }
}

fn find_a2dp_capture_endpoint(device_name: &str) -> Option<(IMMDevice, String)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let col = enumerator
            .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
            .ok()?;
        let count = col.GetCount().ok()?;
        let target_lower = device_name.to_lowercase();

        for i in 0..count {
            if let Ok(dev) = col.Item(i) {
                let fname = read_friendly_name(&dev);
                let lower = fname.to_lowercase();
                if lower.contains("a2dp snk")
                    && (target_lower.is_empty() || lower.contains(&target_lower))
                {
                    return Some((dev, fname));
                }
            }
        }
        None
    }
}

pub fn ensure_a2dp_capture_unmuted_and_full_volume(device_name: &str) {
    let Some((dev, _)) = find_a2dp_capture_endpoint(device_name) else {
        return;
    };
    unsafe {
        if let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
            if let Ok(muted) = vol.GetMute() {
                if muted.as_bool() {
                    let _ = vol.SetMute(false, &GUID::zeroed());
                }
            }
            if let Ok(level) = vol.GetMasterVolumeLevelScalar() {
                if level < 0.95 {
                    let _ = vol.SetMasterVolumeLevelScalar(1.0, &GUID::zeroed());
                }
            }
        }
    }
}

pub fn read_a2dp_capture_peak(device_name: &str) -> Option<(bool, f32)> {
    let (dev, _) = find_a2dp_capture_endpoint(device_name)?;
    unsafe {
        if let Ok(meter) = dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None) {
            if let Ok(peak) = meter.GetPeakValue() {
                return Some((true, peak));
            }
        }
    }
    Some((true, 0.0))
}

pub fn ensure_a2dp_render_session_unmuted(device_name: &str) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return;
        };
        let Ok(def) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return;
        };
        let Ok(mgr) = def.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return;
        };
        let Ok(sess_enum) = mgr.GetSessionEnumerator() else {
            return;
        };
        let count = sess_enum.GetCount().unwrap_or(0);
        let target_lower = device_name.to_lowercase();

        for i in 0..count {
            if let Ok(ctrl) = sess_enum.GetSession(i) {
                if let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() {
                    let dname = ctrl2
                        .GetDisplayName()
                        .ok()
                        .and_then(|p| p.to_string().ok())
                        .unwrap_or_default()
                        .to_lowercase();
                    if dname.contains("a2dp snk")
                        && (target_lower.is_empty() || dname.contains(&target_lower))
                    {
                        if let Ok(sv) = ctrl.cast::<ISimpleAudioVolume>() {
                            if let Ok(muted) = sv.GetMute() {
                                if muted.as_bool() {
                                    let _ = sv.SetMute(false, &GUID::zeroed());
                                }
                            }
                            if let Ok(level) = sv.GetMasterVolume() {
                                if level < 0.95 {
                                    let _ = sv.SetMasterVolume(1.0, &GUID::zeroed());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn probe_capture_endpoints_summary() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return out;
        };
        let Ok(col) = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) else {
            return out;
        };
        let count = col.GetCount().unwrap_or(0);
        for i in 0..count {
            if let Ok(dev) = col.Item(i) {
                let fname = read_friendly_name(&dev);
                if fname.to_lowercase().contains("a2dp") {
                    let mut vol_s = -1.0f32;
                    let mut mute_b = false;
                    let mut peak_s = -1.0f32;
                    if let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                        vol_s = vol.GetMasterVolumeLevelScalar().unwrap_or(-1.0);
                        mute_b = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                    }
                    if let Ok(meter) = dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None) {
                        peak_s = meter.GetPeakValue().unwrap_or(-1.0);
                    }
                    out.push(format!(
                        "{fname} (vol={vol_s:.2}, mute={mute_b}, peak={peak_s:.4})"
                    ));
                }
            }
        }
    }
    out
}
