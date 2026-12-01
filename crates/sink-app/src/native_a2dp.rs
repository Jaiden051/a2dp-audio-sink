use crate::config::BackendKind;
use crate::events::{
    notify_ui, AppStateHandle, ConnectionStatus, DiscoveredDevice, HfpCommand, NativeCommand,
};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use windows::core::{Interface, HSTRING};
use windows::Devices::Bluetooth::BluetoothDevice;
use windows::Devices::Enumeration::{DeviceInformation, DeviceWatcher, DeviceWatcherStatus};
use windows::Foundation::{IClosable, TypedEventHandler};
use windows::Media::Audio::{
    AudioPlaybackConnection, AudioPlaybackConnectionOpenResultStatus, AudioPlaybackConnectionState,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

pub fn format_bt_mac(addr: u64) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        (addr >> 40) & 0xFF,
        (addr >> 32) & 0xFF,
        (addr >> 24) & 0xFF,
        (addr >> 16) & 0xFF,
        (addr >> 8) & 0xFF,
        addr & 0xFF
    )
}

#[derive(Debug)]
enum InternalEvent {
    AddedOrUpdated(String),
    Removed(String),
    StateChanged(String, AudioPlaybackConnectionState),
    Cmd(NativeCommand),
    CooldownTick,
}

pub fn spawn_native_a2dp_worker(
    state: AppStateHandle,
    hfp_tx: Sender<HfpCommand>,
) -> Sender<NativeCommand> {
    let (tx, rx) = mpsc::channel::<NativeCommand>();
    let tx_clone = tx.clone();

    std::thread::Builder::new()
        .name("native-a2dp-worker".into())
        .spawn(move || {
            unsafe {
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            }
            worker_loop(state, hfp_tx, rx, tx_clone);
        })
        .expect("spawn native-a2dp-worker");

    tx
}

fn worker_loop(
    state: AppStateHandle,
    hfp_tx: Sender<HfpCommand>,
    ext_rx: Receiver<NativeCommand>,
    _self_tx: Sender<NativeCommand>,
) {
    let (int_tx, int_rx) = mpsc::channel::<InternalEvent>();

    // Forward external commands into unified internal event loop
    let int_tx_fwd = int_tx.clone();
    std::thread::Builder::new()
        .name("native-a2dp-fwd".into())
        .spawn(move || {
            while let Ok(cmd) = ext_rx.recv() {
                if int_tx_fwd.send(InternalEvent::Cmd(cmd)).is_err() {
                    break;
                }
            }
        })
        .ok();

    // Periodic cooldown ticker so Quick Disconnect recovers passive incoming listening cleanly
    let int_tx_tick = int_tx.clone();
    std::thread::Builder::new()
        .name("native-a2dp-tick".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(750));
            if int_tx_tick.send(InternalEvent::CooldownTick).is_err() {
                break;
            }
        })
        .ok();

    // Start DeviceWatcher on AudioPlaybackConnection::GetDeviceSelector()
    let watcher: Option<DeviceWatcher> = match AudioPlaybackConnection::GetDeviceSelector() {
        Ok(selector) => match DeviceInformation::CreateWatcherAqsFilter(&selector) {
            Ok(w) => {
                let tx_add = int_tx.clone();
                let _ = w.Added(&TypedEventHandler::new(
                    move |_w: &Option<DeviceWatcher>, info: &Option<DeviceInformation>| {
                        if let Some(di) = info {
                            if let Ok(id) = di.Id() {
                                let _ = tx_add.send(InternalEvent::AddedOrUpdated(id.to_string()));
                            }
                        }
                        Ok(())
                    },
                ));
                let tx_upd = int_tx.clone();
                let _ = w.Updated(&TypedEventHandler::new(
                    move |_w: &Option<DeviceWatcher>, upd: &Option<windows::Devices::Enumeration::DeviceInformationUpdate>| {
                        if let Some(u) = upd {
                            if let Ok(id) = u.Id() {
                                let _ = tx_upd.send(InternalEvent::AddedOrUpdated(id.to_string()));
                            }
                        }
                        Ok(())
                    },
                ));
                let tx_rem = int_tx.clone();
                let _ = w.Removed(&TypedEventHandler::new(
                    move |_w: &Option<DeviceWatcher>, upd: &Option<windows::Devices::Enumeration::DeviceInformationUpdate>| {
                        if let Some(u) = upd {
                            if let Ok(id) = u.Id() {
                                let _ = tx_rem.send(InternalEvent::Removed(id.to_string()));
                            }
                        }
                        Ok(())
                    },
                ));
                let _ = w.Start();
                Some(w)
            }
            Err(e) => {
                let mut g = state.lock().unwrap();
                g.status_banner = format!("A2DP Watcher failed: {e}");
                notify_ui(&state);
                None
            }
        },
        Err(e) => {
            let mut g = state.lock().unwrap();
            g.status_banner = format!("AudioPlaybackConnection unavailable: {e}");
            notify_ui(&state);
            None
        }
    };

    // Keep AudioPlaybackConnection instances alive here; dropping closes the stream!
    let mut active_conns: HashMap<String, AudioPlaybackConnection> = HashMap::new();
    let mut cooldowns: HashMap<String, Instant> = HashMap::new();

    while let Ok(ev) = int_rx.recv() {
        match ev {
            InternalEvent::AddedOrUpdated(id) => {
                handle_device_seen(&id, &state, &mut active_conns, &mut cooldowns, &int_tx, &hfp_tx);
            }
            InternalEvent::Removed(id) => {
                if let Some(conn) = active_conns.remove(&id) {
                    close_conn(&conn);
                }
                let mut g = state.lock().unwrap();
                if let Some(dev) = g.devices.get_mut(&id) {
                    dev.is_present = false;
                    dev.status = ConnectionStatus::Disconnected;
                }
                notify_ui(&state);
            }
            InternalEvent::StateChanged(id, new_state) => {
                let mut sync_hfp = None;
                {
                    let mut g = state.lock().unwrap();
                    let mic_hfp = g
                        .config
                        .devices
                        .get(&id)
                        .map(|c| c.mic_passthrough_hfp)
                        .unwrap_or(false);
                    let allow_in = g
                        .config
                        .devices
                        .get(&id)
                        .map(|c| c.allow_incoming)
                        .unwrap_or(true);
                    let mut connected_name: Option<String> = None;
                    if let Some(dev) = g.devices.get_mut(&id) {
                        match new_state {
                            AudioPlaybackConnectionState::Opened => {
                                dev.status = ConnectionStatus::Connected;
                                dev.active_codec = String::from("SBC (Native)");
                                connected_name = Some(dev.name.clone());
                                if mic_hfp {
                                    sync_hfp = Some((id.clone(), dev.container_id.clone(), true));
                                }
                            }
                            AudioPlaybackConnectionState::Closed => {
                                dev.status = if allow_in && active_conns.contains_key(&id) {
                                    ConnectionStatus::Listening
                                } else {
                                    ConnectionStatus::Disconnected
                                };
                                if mic_hfp {
                                    sync_hfp = Some((id.clone(), dev.container_id.clone(), false));
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(n) = connected_name {
                        g.status_banner = format!("Connected to {n}");
                    }
                }
                if let Some((did, cid, en)) = sync_hfp {
                    let _ = hfp_tx.send(HfpCommand::SyncDevice {
                        device_id: did,
                        container_id: cid,
                        enable: en,
                    });
                }
                notify_ui(&state);
            }
            InternalEvent::Cmd(NativeCommand::Connect(id)) => {
                cooldowns.remove(&id);
                connect_device(&id, &state, &mut active_conns, &int_tx, &hfp_tx);
            }
            InternalEvent::Cmd(NativeCommand::DisconnectDevice(id)) => {
                disconnect_device(&id, &state, &mut active_conns, &mut cooldowns, &hfp_tx);
            }
            InternalEvent::Cmd(NativeCommand::QuickDisconnectAll) => {
                let ids: Vec<String> = active_conns.keys().cloned().collect();
                for id in ids {
                    disconnect_device(&id, &state, &mut active_conns, &mut cooldowns, &hfp_tx);
                }
                let _ = hfp_tx.send(HfpCommand::DisconnectAll);
                let mut g = state.lock().unwrap();
                g.status_banner = String::from("Disconnected");
                notify_ui(&state);
            }
            InternalEvent::Cmd(NativeCommand::RefreshPolicies) => {
                let ids: Vec<String> = {
                    let g = state.lock().unwrap();
                    g.devices.keys().cloned().collect()
                };
                for id in ids {
                    apply_policy_for_device(&id, &state, &mut active_conns, &cooldowns, &int_tx, &hfp_tx);
                }
                notify_ui(&state);
            }
            InternalEvent::CooldownTick => {
                let now = Instant::now();
                let expired: Vec<String> = cooldowns
                    .iter()
                    .filter(|(_, until)| now >= **until)
                    .map(|(k, _)| k.clone())
                    .collect();
                for id in expired {
                    cooldowns.remove(&id);
                    apply_policy_for_device(&id, &state, &mut active_conns, &cooldowns, &int_tx, &hfp_tx);
                }
            }
        }
    }

    if let Some(w) = watcher {
        if let Ok(s) = w.Status() {
            if s == DeviceWatcherStatus::Started || s == DeviceWatcherStatus::EnumerationCompleted {
                let _ = w.Stop();
            }
        }
    }
}

fn close_conn(conn: &AudioPlaybackConnection) {
    if let Ok(closable) = conn.cast::<IClosable>() {
        let _ = closable.Close();
    }
}

fn query_device_metadata(id: &str) -> (String, String, String) {
    let hid = HSTRING::from(id);
    let mut name = String::new();
    let mut mac = String::new();
    let mut container_id = String::new();

    if let Ok(op) = DeviceInformation::CreateFromIdAsync(&hid) {
        if let Ok(di) = op.get() {
            if let Ok(n) = di.Name() {
                name = n.to_string();
            }
            if let Ok(props) = di.Properties() {
                let key = HSTRING::from("System.Devices.ContainerId");
                if let Ok(val) = props.Lookup(&key) {
                    if let Ok(pv) = val.cast::<windows::Foundation::IPropertyValue>() {
                        if let Ok(g) = pv.GetGuid() {
                            container_id = format!("{:?}", g);
                        }
                    }
                }
            }
        }
    }

    if let Ok(op) = BluetoothDevice::FromIdAsync(&hid) {
        if let Ok(bt) = op.get() {
            if name.is_empty() {
                if let Ok(n) = bt.Name() {
                    name = n.to_string();
                }
            }
            if let Ok(addr) = bt.BluetoothAddress() {
                mac = format_bt_mac(addr);
            }
        }
    }

    if name.is_empty() {
        name = String::from("Bluetooth Audio Device");
    }

    (name, mac, container_id)
}

fn handle_device_seen(
    id: &str,
    state: &AppStateHandle,
    active_conns: &mut HashMap<String, AudioPlaybackConnection>,
    cooldowns: &mut HashMap<String, Instant>,
    int_tx: &Sender<InternalEvent>,
    hfp_tx: &Sender<HfpCommand>,
) {
    let (name, mac, container_id) = query_device_metadata(id);
    {
        let mut g = state.lock().unwrap();
        let saved_backend = g
            .config
            .devices
            .get(id)
            .map(|c| c.backend)
            .unwrap_or(BackendKind::WindowsNative);
        let saved_codec_label = match saved_backend {
            BackendKind::WindowsNative => String::from("SBC (Native)"),
            BackendKind::WinUsbDongle => g
                .config
                .devices
                .get(id)
                .map(|c| c.preferred_codec.label().to_string())
                .unwrap_or_else(|| String::from("Auto")),
        };
        g.config.get_or_insert_device(id, &name, &mac);
        let _ = g.config.save();

        let entry = g
            .devices
            .entry(id.to_string())
            .or_insert_with(|| DiscoveredDevice {
                id: id.to_string(),
                name: name.clone(),
                mac_address: mac.clone(),
                container_id: container_id.clone(),
                is_present: true,
                status: ConnectionStatus::Disconnected,
                active_codec: saved_codec_label,
                hfp_status: String::from("Off"),
            });
        entry.name = name;
        if !mac.is_empty() {
            entry.mac_address = mac;
        }
        if !container_id.is_empty() {
            entry.container_id = container_id;
        }
        entry.is_present = true;
    }

    apply_policy_for_device(id, state, active_conns, cooldowns, int_tx, hfp_tx);
    notify_ui(state);
}

fn ensure_listening_conn(
    id: &str,
    active_conns: &mut HashMap<String, AudioPlaybackConnection>,
    int_tx: &Sender<InternalEvent>,
) -> Result<(), String> {
    if active_conns.contains_key(id) {
        return Ok(());
    }
    let hid = HSTRING::from(id);
    let conn = AudioPlaybackConnection::TryCreateFromId(&hid)
        .map_err(|e| format!("TryCreateFromId failed: {e}"))?;

    let id_evt = id.to_string();
    let tx_evt = int_tx.clone();
    let _ = conn.StateChanged(&TypedEventHandler::new(
        move |sender: &Option<AudioPlaybackConnection>, _| {
            if let Some(c) = sender {
                if let Ok(st) = c.State() {
                    let _ = tx_evt.send(InternalEvent::StateChanged(id_evt.clone(), st));
                }
            }
            Ok(())
        },
    ));

    conn.StartAsync()
        .map_err(|e| format!("StartAsync failed: {e}"))?
        .get()
        .map_err(|e| format!("StartAsync get failed: {e}"))?;

    active_conns.insert(id.to_string(), conn);
    Ok(())
}

fn apply_policy_for_device(
    id: &str,
    state: &AppStateHandle,
    active_conns: &mut HashMap<String, AudioPlaybackConnection>,
    cooldowns: &HashMap<String, Instant>,
    int_tx: &Sender<InternalEvent>,
    hfp_tx: &Sender<HfpCommand>,
) {
    if cooldowns.contains_key(id) {
        return;
    }

    let (backend, allow_incoming, auto_connect) = {
        let g = state.lock().unwrap();
        match g.config.devices.get(id) {
            Some(c) => (c.backend, c.allow_incoming, c.auto_connect),
            None => (BackendKind::WindowsNative, true, false),
        }
    };

    if backend != BackendKind::WindowsNative {
        if let Some(conn) = active_conns.remove(id) {
            close_conn(&conn);
        }
        return;
    }

    if auto_connect {
        connect_device(id, state, active_conns, int_tx, hfp_tx);
    } else if allow_incoming {
        if ensure_listening_conn(id, active_conns, int_tx).is_ok() {
            let is_open = active_conns
                .get(id)
                .and_then(|c| c.State().ok())
                .map(|s| s == AudioPlaybackConnectionState::Opened)
                .unwrap_or(false);
            let mut g = state.lock().unwrap();
            if let Some(dev) = g.devices.get_mut(id) {
                dev.status = if is_open {
                    ConnectionStatus::Connected
                } else {
                    ConnectionStatus::Listening
                };
            }
        }
    } else if let Some(conn) = active_conns.remove(id) {
        close_conn(&conn);
        let mut g = state.lock().unwrap();
        if let Some(dev) = g.devices.get_mut(id) {
            dev.status = ConnectionStatus::Disconnected;
        }
    }
}

fn connect_device(
    id: &str,
    state: &AppStateHandle,
    active_conns: &mut HashMap<String, AudioPlaybackConnection>,
    int_tx: &Sender<InternalEvent>,
    hfp_tx: &Sender<HfpCommand>,
) {
    {
        let mut g = state.lock().unwrap();
        if let Some(dev) = g.devices.get_mut(id) {
            dev.status = ConnectionStatus::Connecting;
        }
        g.status_banner = String::from("Connecting audio sink...");
    }
    notify_ui(state);

    if let Err(err) = ensure_listening_conn(id, active_conns, int_tx) {
        let mut g = state.lock().unwrap();
        if let Some(dev) = g.devices.get_mut(id) {
            dev.status = ConnectionStatus::Disconnected;
        }
        g.status_banner = err;
        notify_ui(state);
        return;
    }

    let open_res = if let Some(conn) = active_conns.get(id) {
        conn.OpenAsync().and_then(|op| op.get())
    } else {
        return;
    };

    let mut hfp_sync = None;
    {
        let mut g = state.lock().unwrap();
        let mic_hfp = g
            .config
            .devices
            .get(id)
            .map(|c| c.mic_passthrough_hfp)
            .unwrap_or(false);
        match open_res {
            Ok(res) => match res.Status() {
                Ok(AudioPlaybackConnectionOpenResultStatus::Success) => {
                    let mut connected_name = None;
                    if let Some(dev) = g.devices.get_mut(id) {
                        dev.status = ConnectionStatus::Connected;
                        dev.active_codec = String::from("SBC (Native)");
                        connected_name = Some(dev.name.clone());
                        if mic_hfp {
                            hfp_sync = Some((id.to_string(), dev.container_id.clone(), true));
                        }
                    }
                    if let Some(n) = connected_name {
                        g.status_banner = format!("Connected to {n}");
                    }
                }
                Ok(AudioPlaybackConnectionOpenResultStatus::DeniedBySystem) => {
                    if let Some(dev) = g.devices.get_mut(id) {
                        dev.status = ConnectionStatus::Listening;
                    }
                    g.status_banner = String::from("Connection denied by system");
                }
                Ok(AudioPlaybackConnectionOpenResultStatus::RequestTimedOut) => {
                    if let Some(dev) = g.devices.get_mut(id) {
                        dev.status = ConnectionStatus::Listening;
                    }
                    g.status_banner =
                        String::from("Timed out — ensure phone Bluetooth is on and in range");
                }
                _ => {
                    if let Some(dev) = g.devices.get_mut(id) {
                        dev.status = ConnectionStatus::Listening;
                    }
                    g.status_banner = String::from("Phone unavailable or refused connection");
                }
            },
            Err(e) => {
                if let Some(dev) = g.devices.get_mut(id) {
                    dev.status = ConnectionStatus::Disconnected;
                }
                g.status_banner = format!("OpenAsync error: {e}");
            }
        }
    }

    if let Some((did, cid, en)) = hfp_sync {
        let _ = hfp_tx.send(HfpCommand::SyncDevice {
            device_id: did,
            container_id: cid,
            enable: en,
        });
    }
    notify_ui(state);
}

fn disconnect_device(
    id: &str,
    state: &AppStateHandle,
    active_conns: &mut HashMap<String, AudioPlaybackConnection>,
    cooldowns: &mut HashMap<String, Instant>,
    hfp_tx: &Sender<HfpCommand>,
) {
    if let Some(conn) = active_conns.remove(id) {
        close_conn(&conn);
    }
    // 4-second cooldown prevents phone from immediately re-opening the sink stream
    cooldowns.insert(id.to_string(), Instant::now() + Duration::from_secs(4));

    let mut container_id = String::new();
    {
        let mut g = state.lock().unwrap();
        if let Some(dev) = g.devices.get_mut(id) {
            dev.status = ConnectionStatus::Cooldown;
            container_id = dev.container_id.clone();
        }
    }
    if !container_id.is_empty() {
        let _ = hfp_tx.send(HfpCommand::SyncDevice {
            device_id: id.to_string(),
            container_id,
            enable: false,
        });
    }
    notify_ui(state);
}

pub fn probe_device_selector() -> Result<String, String> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    AudioPlaybackConnection::GetDeviceSelector()
        .map(|s| s.to_string())
        .map_err(|e| format!("{e}"))
}
