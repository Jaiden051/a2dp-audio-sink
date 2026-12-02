use windows::core::GUID;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};

pub fn scalar_to_avrcp(scalar: f32) -> u8 {
    let clamped = scalar.clamp(0.0, 1.0);
    (clamped * 127.0).round() as u8
}

pub fn avrcp_to_scalar(vol_7bit: u8) -> f32 {
    (vol_7bit.min(127) as f32) / 127.0
}

pub fn avrcp_to_percent(vol_7bit: u8) -> u8 {
    ((vol_7bit.min(127) as f32 / 127.0) * 100.0).round() as u8
}

fn open_default_render_volume() -> Option<IAudioEndpointVolume> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

pub fn get_system_volume_avrcp() -> Option<u8> {
    let vol = open_default_render_volume()?;
    unsafe {
        if let Ok(muted) = vol.GetMute() {
            if muted.as_bool() {
                return Some(0);
            }
        }
        let scalar = vol.GetMasterVolumeLevelScalar().ok()?;
        Some(scalar_to_avrcp(scalar))
    }
}

pub fn set_system_volume_avrcp(vol_7bit: u8) -> bool {
    let Some(vol) = open_default_render_volume() else {
        return false;
    };
    let clamped = vol_7bit.min(127);
    unsafe {
        let mute_ok = vol.SetMute(clamped == 0, &GUID::zeroed()).is_ok();
        let lvl_ok = vol
            .SetMasterVolumeLevelScalar(avrcp_to_scalar(clamped), &GUID::zeroed())
            .is_ok();
        mute_ok && lvl_ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_conversions_match_avrcp_7bit_range() {
        assert_eq!(scalar_to_avrcp(-0.5), 0);
        assert_eq!(scalar_to_avrcp(0.0), 0);
        assert_eq!(scalar_to_avrcp(0.5), 64);
        assert_eq!(scalar_to_avrcp(1.0), 127);
        assert_eq!(scalar_to_avrcp(1.5), 127);

        assert!((avrcp_to_scalar(0) - 0.0).abs() < 1e-6);
        assert!((avrcp_to_scalar(127) - 1.0).abs() < 1e-6);
        assert!((avrcp_to_scalar(200) - 1.0).abs() < 1e-6);
        assert!((avrcp_to_scalar(64) - (64.0 / 127.0)).abs() < 1e-6);

        assert_eq!(avrcp_to_percent(0), 0);
        assert_eq!(avrcp_to_percent(64), 50);
        assert_eq!(avrcp_to_percent(127), 100);
        assert_eq!(avrcp_to_percent(255), 100);
    }
}
