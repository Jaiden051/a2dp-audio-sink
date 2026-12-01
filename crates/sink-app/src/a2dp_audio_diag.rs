use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::{GUID, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_NO_MORE_ITEMS;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_READ, REG_VALUE_TYPE,
};

const MMDEVICES_CAPTURE_KEY: &str =
    "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Capture";
const PROP_DESC: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";
const PROP_BUS_ID: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},2";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn reg_read_dword(hkey: HKEY, name: &str) -> Option<u32> {
    let nw = wide(name);
    let mut ty = REG_VALUE_TYPE(0);
    let mut val = 0u32;
    let mut len = 4u32;
    unsafe {
        if RegQueryValueExW(
            hkey,
            PCWSTR(nw.as_ptr()),
            None,
            Some(&mut ty),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut len),
        )
        .is_ok()
            && len == 4
        {
            Some(val)
        } else {
            None
        }
    }
}

fn reg_read_sz(hkey: HKEY, name: &str) -> Option<String> {
    let nw = wide(name);
    let mut len = 0u32;
    unsafe {
        if RegQueryValueExW(hkey, PCWSTR(nw.as_ptr()), None, None, None, Some(&mut len)).is_err()
            || len < 2
        {
            return None;
        }
        let mut buf = vec![0u16; (len as usize + 1) / 2];
        if RegQueryValueExW(
            hkey,
            PCWSTR(nw.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut len),
        )
        .is_ok()
        {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..end]))
        } else {
            None
        }
    }
}

fn list_active_a2dp_capture_guids() -> Vec<(String, String, String)> {
    let mut results = Vec::new();
    let root_w = wide(MMDEVICES_CAPTURE_KEY);
    unsafe {
        let mut root_key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(root_w.as_ptr()),
            0,
            KEY_READ,
            &mut root_key,
        )
        .is_err()
        {
            return results;
        }

        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 128];
            let mut name_len = name_buf.len() as u32;
            let err = RegEnumKeyExW(
                root_key,
                idx,
                PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                PWSTR::null(),
                None,
                None,
            );
            idx += 1;
            if err == ERROR_NO_MORE_ITEMS || err.is_err() {
                break;
            }
            let guid = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let sub_w = wide(&guid);
            let mut dev_key = HKEY::default();
            if RegOpenKeyExW(root_key, PCWSTR(sub_w.as_ptr()), 0, KEY_READ, &mut dev_key).is_ok() {
                let state = reg_read_dword(dev_key, "DeviceState").unwrap_or(0);
                if state == 1 {
                    let props_w = wide("Properties");
                    let mut props_key = HKEY::default();
                    if RegOpenKeyExW(
                        dev_key,
                        PCWSTR(props_w.as_ptr()),
                        0,
                        KEY_READ,
                        &mut props_key,
                    )
                    .is_ok()
                    {
                        let desc = reg_read_sz(props_key, PROP_DESC).unwrap_or_default();
                        let bus_id = reg_read_sz(props_key, PROP_BUS_ID).unwrap_or_default();
                        if desc.to_lowercase().contains("a2dp snk") {
                            results.push((guid, desc, bus_id));
                        }
                        let _ = RegCloseKey(props_key);
                    }
                }
                let _ = RegCloseKey(dev_key);
            }
        }
        let _ = RegCloseKey(root_key);
    }
    results
}

fn find_a2dp_capture_endpoint(device_name: &str, mac_address: &str) -> Option<(IMMDevice, String)> {
    let entries = list_active_a2dp_capture_guids();
    if entries.is_empty() {
        return None;
    }
    let name_lower = device_name.to_lowercase();
    let mac_hex: String = mac_address
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_lowercase();

    let matched = entries.into_iter().find(|(_, desc, bus)| {
        let dl = desc.to_lowercase();
        let bl = bus.to_lowercase();
        (!mac_hex.is_empty() && bl.contains(&mac_hex))
            || (!name_lower.is_empty() && dl.contains(&name_lower))
            || (mac_hex.is_empty() && name_lower.is_empty())
    })?;

    let endpoint_id = format!("{{0.0.1.00000000}}.{}", matched.0);
    let ep_w = wide(&endpoint_id);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let dev = enumerator.GetDevice(PCWSTR(ep_w.as_ptr())).ok()?;
        Some((dev, matched.1))
    }
}

pub fn ensure_a2dp_capture_unmuted_and_full_volume(device_name: &str, mac_address: &str) {
    let Some((dev, _)) = find_a2dp_capture_endpoint(device_name, mac_address) else {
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

pub fn read_a2dp_capture_peak(device_name: &str, mac_address: &str) -> Option<(bool, f32)> {
    let (dev, _) = find_a2dp_capture_endpoint(device_name, mac_address)?;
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
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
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
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return out;
        };
        for (guid, desc, _) in list_active_a2dp_capture_guids() {
            let endpoint_id = format!("{{0.0.1.00000000}}.{guid}");
            let ep_w = wide(&endpoint_id);
            let mut vol_s = -1.0f32;
            let mut mute_b = false;
            let mut peak_s = -1.0f32;
            if let Ok(dev) = enumerator.GetDevice(PCWSTR(ep_w.as_ptr())) {
                if let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    vol_s = vol.GetMasterVolumeLevelScalar().unwrap_or(-1.0);
                    mute_b = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                }
                if let Ok(meter) = dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None) {
                    peak_s = meter.GetPeakValue().unwrap_or(-1.0);
                }
            }
            out.push(format!(
                "{desc} (vol={vol_s:.2}, mute={mute_b}, peak={peak_s:.4})"
            ));
        }
    }
    out
}
