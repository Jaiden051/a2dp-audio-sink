use crate::events::{notify_ui, AppStateHandle, HfpCommand};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use windows::core::{Interface, HSTRING, PWSTR};
use windows::ApplicationModel::Calls::{PhoneLineTransport, PhoneLineTransportDevice};
use windows::Devices::Enumeration::{DeviceAccessStatus, DeviceInformation};
use windows::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE;
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

pub fn has_package_identity() -> bool {
    unsafe {
        let mut len = 0u32;
        let err = GetCurrentPackageFullName(&mut len, PWSTR::null());
        err != APPMODEL_ERROR_NO_PACKAGE && len > 0
    }
}

pub fn probe_hfp_status() -> String {
    if !has_package_identity() {
        return String::from("Unpackaged (install Sparse Package for HFP mic passthrough)");
    }
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    match PhoneLineTransportDevice::GetDeviceSelectorForPhoneLineTransport(
        PhoneLineTransport::Bluetooth,
    ) {
        Ok(sel) => format!("Packaged; selector ready ({} chars)", sel.len()),
        Err(e) => format!("Packaged; selector error: {e}"),
    }
}

pub fn spawn_hfp_worker(state: AppStateHandle) -> Sender<HfpCommand> {
    let (tx, rx) = mpsc::channel::<HfpCommand>();

    std::thread::Builder::new()
        .name("hfp-worker".into())
        .spawn(move || {
            unsafe {
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            }
            hfp_loop(state, rx);
        })
        .expect("spawn hfp-worker");

    tx
}

fn hfp_loop(state: AppStateHandle, rx: Receiver<HfpCommand>) {
    let packaged = has_package_identity();
    {
        let mut g = state.lock().unwrap();
        g.hfp_global_status = if packaged {
            String::from("HFP Call Mic ready (Sparse Package active)")
        } else {
            String::from("HFP Call Mic requires Sparse Package (optional in Installer)")
        };
    }
    notify_ui(&state);

    let mut connected_transports: HashMap<String, PhoneLineTransportDevice> = HashMap::new();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            HfpCommand::SyncDevice {
                device_id,
                container_id,
                enable,
            } => {
                if !enable {
                    if let Some(dev) = connected_transports.remove(&device_id) {
                        let _ = dev.UnregisterApp();
                    }
                    set_dev_hfp_status(&state, &device_id, "Off");
                    continue;
                }

                if !packaged {
                    set_dev_hfp_status(&state, &device_id, "Needs Sparse Package (via Installer)");
                    continue;
                }

                match activate_hfp_for_container(&container_id) {
                    Ok((dev, status_msg)) => {
                        connected_transports.insert(device_id.clone(), dev);
                        set_dev_hfp_status(&state, &device_id, &status_msg);
                    }
                    Err(err_msg) => {
                        set_dev_hfp_status(&state, &device_id, &err_msg);
                    }
                }
            }
            HfpCommand::DisconnectAll => {
                for (device_id, dev) in connected_transports.drain() {
                    let _ = dev.UnregisterApp();
                    set_dev_hfp_status(&state, &device_id, "Off");
                }
            }
        }
    }
}

fn set_dev_hfp_status(state: &AppStateHandle, device_id: &str, msg: &str) {
    {
        let mut g = state.lock().unwrap();
        if let Some(d) = g.devices.get_mut(device_id) {
            d.hfp_status = msg.to_string();
        }
    }
    notify_ui(state);
}

fn find_transport_by_container(target_container: &str) -> Result<PhoneLineTransportDevice, String> {
    let selector = PhoneLineTransportDevice::GetDeviceSelectorForPhoneLineTransport(
        PhoneLineTransport::Bluetooth,
    )
    .map_err(|e| format!("HFP selector error: {e}"))?;

    let list = DeviceInformation::FindAllAsyncAqsFilter(&selector)
        .map_err(|e| format!("HFP FindAllAsync error: {e}"))?
        .get()
        .map_err(|e| format!("HFP enumeration failed: {e}"))?;

    let count = list.Size().unwrap_or(0);
    let key = HSTRING::from("System.Devices.ContainerId");

    for i in 0..count {
        if let Ok(di) = list.GetAt(i) {
            let mut matched = target_container.is_empty() && count == 1;
            if let Ok(props) = di.Properties() {
                if let Ok(val) = props.Lookup(&key) {
                    if let Ok(pv) = val.cast::<windows::Foundation::IPropertyValue>() {
                        if let Ok(guid) = pv.GetGuid() {
                            let gstr = format!("{:?}", guid);
                            if gstr.eq_ignore_ascii_case(target_container) {
                                matched = true;
                            }
                        }
                    }
                }
            }
            if matched {
                if let Ok(id) = di.Id() {
                    if let Ok(tdev) = PhoneLineTransportDevice::FromId(&id) {
                        return Ok(tdev);
                    }
                }
            }
        }
    }

    Err(String::from("HFP transport not found (pair phone for Calls)"))
}

fn activate_hfp_for_container(
    container_id: &str,
) -> Result<(PhoneLineTransportDevice, String), String> {
    let dev = find_transport_by_container(container_id)?;

    let access = dev
        .RequestAccessAsync()
        .map_err(|e| format!("HFP RequestAccess error: {e}"))?
        .get()
        .map_err(|e| format!("HFP access check failed: {e}"))?;

    if access != DeviceAccessStatus::Allowed {
        return Err(format!("HFP access denied ({access:?})"));
    }

    if !dev.IsRegistered().unwrap_or(false) {
        if let Err(e) = dev.RegisterApp() {
            return Err(format!(
                "HFP RegisterApp blocked (Phone Link active or OS policy: {e})"
            ));
        }
    }

    let ok = dev
        .ConnectAsync()
        .map_err(|e| format!("HFP ConnectAsync error: {e}"))?
        .get()
        .map_err(|e| format!("HFP Connect failed: {e}"))?;

    if ok {
        Ok((dev, String::from("Active (PC Mic Ready for Calls)")))
    } else {
        Err(String::from("HFP Connect returned false (Phone Link may own call line)"))
    }
}
