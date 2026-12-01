use crate::a2dp_audio_diag::{
    ensure_a2dp_capture_unmuted_and_full_volume, ensure_a2dp_render_session_unmuted,
    read_a2dp_capture_peak,
};
use crate::config::BackendKind;
use crate::events::{
    notify_ui, AppStateHandle, ConnectionStatus, DiscoveredDevice, HfpCommand, NativeCommand,
};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use windows::core::{Interface, HSTRING};
use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothDevice};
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

pub fn is_bt_device_connected(id: &str) -> bool {
    let hid = HSTRING::from(id);
    if let Ok(op) = BluetoothDevice::FromIdAsync(&hid) {
        if let Ok(bt) = op.get() {
            if let Ok(st) = bt.ConnectionStatus() {
                return st == BluetoothConnectionStatus::Connected;
            }
        }
    }
    false
}

#[derive(Debug)]
enum InternalEvent {
    AddedOrUpdated(String),
    Removed(String),
    StateChanged(String, AudioPlaybackConnectionState),
    Cmd(NativeCommand),
    ReconcileTick,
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

    // Periodic tick (1.5s) to expire Quick Disconnect cooldowns AND reconcile true BT state + audio signal
    let int_tx_tick = int_tx.clone();
    std::thread::Builder::new()
        .name("native-a2dp-tick".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(1500));
            if int_tx_tick.send(InternalEvent::ReconcileTick).is_err() {
                break;
            }
        })
        .ok();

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
                    move |_w: &Option<DeviceWatcher>,
                          upd: &Option<windows::Devices::Enumeration::DeviceInformationUpdate>| {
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
                    move |_w: &Option<DeviceWatcher>,
                          upd: &Option<windows::Devices::Enumeration::DeviceInformationUpdate>| {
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

    // Keep AudioPlaybackConnection instances alive here; dropping closes the stream.
    let mut active_conns: HashMap<String, AudioPlaybackConnection> = HashMap::new();
    let mut cooldowns: HashMap<String, Instant> = HashMap::new();
    let mut opened_by_app: HashSet<String> = HashSet::new();
    let mut auto_rehandshook: HashSet<String> = HashSet::new();

    while let Ok(ev) = int_rx.recv() {
        match ev {
            InternalEvent::AddedOrUpdated(id) => {
                handle_device_seen(
                    &id,
                    &state,
                    &mut active_conns,
                    &mut cooldowns,
                    &mut opened_by_app,
                    &mut auto_rehandshook,
                    &int_tx,
                    &hfp_tx,
                );
            }
            InternalEvent::Removed(id) => {
                opened_by_app.remove(&id);
                auto_rehandshook.remove(&id);
                if let Some(conn) = active_conns.remove(&id) {
                    close_conn(&conn);
                }
                let mut g = state.lock().unwrap();
                if let Some(dev) = g.devices.get_mut(&id) {
                    dev.is_present = false;
                    dev.status = ConnectionStatus::Disconnected;
                    dev.audio_signal_active = false;
                }
                notify_ui(&state);
            }
            InternalEvent::StateChanged(id, new_state) => {
                if cooldowns.contains_key(&id) {
                    continue;
                }
                let bt_connected = is_bt_device_connected(&id);
                match new_state {
                    AudioPlaybackConnectionState::Opened if bt_connected => {
                        let needs_open = !opened_by_app.contains(&id);
                        if needs_open {
                            connect_device(
                                &id,
                                false,
                                &state,
                                &mut active_conns,
                                &mut opened_by_app,
                                &mut auto_rehandshook,
                                &int_tx,
                                &hfp_tx,
                            );
                        } else {
                            let mut sync_hfp = None;
                            {
                                let mut g = state.lock().unwrap();
                                let mic_hfp = g
                                    .config
                                    .devices
                                    .get(&id)
                                    .map(|c| c.mic_passthrough_hfp)
                                    .unwrap_or(false);
                                let mut connected_name = None;
                                if let Some(dev) = g.devices.get_mut(&id) {
                                    dev.status = ConnectionStatus::Connected;
                                    dev.active_codec = String::from("SBC (Native)");
                                    connected_name = Some(dev.name.clone());
                                    if mic_hfp {
                                        sync_hfp = Some((id.clone(), dev.container_id.clone(), true));
                                    }
                                }
                                if let Some(n) = connected_name {
                                    ensure_a2dp_capture_unmuted_and_full_volume(&n);
                                    ensure_a2dp_render_session_unmuted(&n);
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
                    }
                    _ => {
                        opened_by_app.remove(&id);
                        auto_rehandshook.remove(&id);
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
                            if let Some(dev) = g.devices.get_mut(&id) {
                                dev.status = if allow_in && active_conns.contains_key(&id) {
                                    ConnectionStatus::Listening
                                } else {
                                    ConnectionStatus::Disconnected
                                };
                                dev.audio_signal_active = false;
                                if mic_hfp {
                                    sync_hfp = Some((id.clone(), dev.container_id.clone(), false));
                                }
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
                }
            }
            InternalEvent::Cmd(NativeCommand::Connect(id)) => {
                cooldowns.remove(&id);
                connect_device(
                    &id,
                    false,
                    &state,
                    &mut active_conns,
                    &mut opened_by_app,
                    &mut auto_rehandshook,
                    &int_tx,
                    &hfp_tx,
                );
            }
            InternalEvent::Cmd(NativeCommand::RestartAudio(id)) => {
                cooldowns.remove(&id);
                connect_device(
                    &id,
                    true,
                    &state,
                    &mut active_conns,
                    &mut opened_by_app,
                    &mut auto_rehandshook,
                    &int_tx,
                    &hfp_tx,
                );
            }
            InternalEvent::Cmd(NativeCommand::DisconnectDevice(id)) => {
                disconnect_device(
                    &id,
                    &state,
                    &mut active_conns,
                    &mut cooldowns,
                    &mut opened_by_app,
                    &mut auto_rehandshook,
                    &hfp_tx,
                );
            }
            InternalEvent::Cmd(NativeCommand::QuickDisconnectAll) => {
                let ids: Vec<String> = active_conns.keys().cloned().collect();
                for id in ids {
                    disconnect_device(
                        &id,
                        &state,
                        &mut active_conns,
                        &mut cooldowns,
                        &mut opened_by_app,
                        &mut auto_rehandshook,
                        &hfp_tx,
                    );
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
                    apply_policy_for_device(
                        &id,
                        &state,
                        &mut active_conns,
                        &cooldowns,
                        &mut opened_by_app,
                        &mut auto_rehandshook,
                        &int_tx,
                        &hfp_tx,
                    );
                }
                notify_ui(&state);
            }
            InternalEvent::ReconcileTick => {
                let now = Instant::now();
                let expired: Vec<String> = cooldowns
                    .iter()
                    .filter(|(_, until)| now >= **until)
                    .map(|(k, _)| k.clone())
                    .collect();
                for id in expired {
                    cooldowns.remove(&id);
                    apply_policy_for_device(
                        &id,
                        &state,
                        &mut active_conns,
                        &cooldowns,
                        &mut opened_by_app,
                        &mut auto_rehandshook,
                        &int_tx,
                        &hfp_tx,
                    );
                }

                reconcile_all_devices(
                    &state,
                    &mut active_conns,
                    &cooldowns,
                    &mut opened_by_app,
                    &mut auto_rehandshook,
                    &int_tx,
                    &hfp_tx,
                );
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

fn query_device_metadata(id: &str) -> (String, String, String, bool) {
    let hid = HSTRING::from(id);
    let mut name = String::new();
    let mut mac = String::new();
    let mut container_id = String::new();
    let mut bt_connected = false;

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
            if let Ok(st) = bt.ConnectionStatus() {
                bt_connected = st == BluetoothConnectionStatus::Connected;
            }
        }
    }

    if name.is_empty() {
        name = String::from("Bluetooth Audio Device");
    }

    (name, mac, container_id, bt_connected)
}

#[allow(clippy::too_many_arguments)]
fn handle_device_seen(
    id: &str,
    state: &AppStateHandle,
    active_conns: &mut HashMap<String, AudioPlaybackConnection>,
    cooldowns: &mut HashMap<String, Instant>,
    opened_by_app: &mut HashSet<String>,
    auto_rehandshook: &mut HashSet<String>,
    int_tx: &Sender<InternalEvent>,
    hfp_tx: &Sender<HfpCommand>,
) {
    let (name, mac, container_id, _bt_conn) = query_device_metadata(id);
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
                audio_signal_active: false,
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

    apply_policy_for_device(
        id,
        state,
        active_conns,
        cooldowns,
        opened_by_app,
        auto_rehandshook,
        int_tx,
        hfp_tx,
    );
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

#[allow(clippy::too_many_arguments)]
fn apply_policy_for_device(
    id: &str,
    state: &AppStateHandle,
    active_conns: &mut HashMap<String, AudioPlaybackConnection>,
    cooldowns: &HashMap<String, Instant>,
    opened_by_app: &mut HashSet<String>,
    auto_rehandshook: &mut HashSet<String>,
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
        opened_by_app.remove(id);
        auto_rehandshook.remove(id);
        if let Some(conn) = active_conns.remove(id) {
            close_conn(&conn);
        }
        return;
    }

    let bt_connected = is_bt_device_connected(id);

    if auto_connect || (allow_incoming && bt_connected) {
        if !opened_by_app.contains(id) {
            connect_device(
                id,
                false,
                state,
                active_conns,
                opened_by_app,
                auto_rehandshook,
                int_tx,
                hfp_tx,
            );
        }
    } else if allow_incoming {
        opened_by_app.remove(id);
        auto_rehandshook.remove(id);
        if ensure_listening_conn(id, active_conns, int_tx).is_ok() {
            let mut g = state.lock().unwrap();
            if let Some(dev) = g.devices.get_mut(id) {
                dev.status = ConnectionStatus::Listening;
                dev.audio_signal_active = false;
            }
        }
    } else {
        opened_by_app.remove(id);
        auto_rehandshook.remove(id);
        if let Some(conn) = active_conns.remove(id) {
            close_conn(&conn);
        }
        let mut g = state.lock().unwrap();
        if let Some(dev) = g.devices.get_mut(id) {
            dev.status = ConnectionStatus::Disconnected;
            dev.audio_signal_active = false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn connect_device(
    id: &str,
    force_reset: bool,
    state: &AppStateHandle,
    active_conns: &mut HashMap<String, AudioPlaybackConnection>,
    opened_by_app: &mut HashSet<String>,
    auto_rehandshook: &mut HashSet<String>,
    int_tx: &Sender<InternalEvent>,
    hfp_tx: &Sender<HfpCommand>,
) {
    {
        let mut g = state.lock().unwrap();
        if let Some(dev) = g.devices.get_mut(id) {
            dev.status = ConnectionStatus::Connecting;
        }
        g.status_banner = if force_reset {
            String::from("Restarting A2DP audio stream...")
        } else {
            String::from("Connecting audio sink...")
        };
    }
    notify_ui(state);

    if force_reset {
        opened_by_app.remove(id);
        if let Some(conn) = active_conns.remove(id) {
            close_conn(&conn);
            std::thread::sleep(Duration::from_millis(400));
        }
    }

    if let Err(err) = ensure_listening_conn(id, active_conns, int_tx) {
        let mut g = state.lock().unwrap();
        if let Some(dev) = g.devices.get_mut(id) {
            dev.status = ConnectionStatus::Disconnected;
            dev.audio_signal_active = false;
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

    let dev_name = {
        let g = state.lock().unwrap();
        g.devices
            .get(id)
            .map(|d| d.name.clone())
            .unwrap_or_default()
    };

    let mut open_succeeded = matches!(
        &open_res,
        Ok(res) if res.Status() == Ok(AudioPlaybackConnectionOpenResultStatus::Success)
    );

    // Windows 11 silent-first-connection mitigation: if OpenAsync succeeded but the A2DP capture
    // endpoint isn't active or has zero signal after settling, perform ONE clean re-handshake.
    if open_succeeded && !force_reset && !auto_rehandshook.contains(id) {
        ensure_a2dp_capture_unmuted_and_full_volume(&dev_name);
        ensure_a2dp_render_session_unmuted(&dev_name);
        std::thread::sleep(Duration::from_millis(850));
        let endpoint_ready = matches!(read_a2dp_capture_peak(&dev_name), Some((true, pk)) if pk > 0.0001);
        if !endpoint_ready {
            auto_rehandshook.insert(id.to_string());
            if let Some(conn) = active_conns.remove(id) {
                close_conn(&conn);
                std::thread::sleep(Duration::from_millis(350));
            }
            if ensure_listening_conn(id, active_conns, int_tx).is_ok() {
                if let Some(conn) = active_conns.get(id) {
                    if let Ok(r2) = conn.OpenAsync().and_then(|op| op.get()) {
                        open_succeeded =
                            r2.Status() == Ok(AudioPlaybackConnectionOpenResultStatus::Success);
                    }
                }
            }
        }
    }

    let bt_connected = is_bt_device_connected(id);
    let mut hfp_sync = None;
    {
        let mut g = state.lock().unwrap();
        let mic_hfp = g
            .config
            .devices
            .get(id)
            .map(|c| c.mic_passthrough_hfp)
            .unwrap_or(false);
        let allow_in = g
            .config
            .devices
            .get(id)
            .map(|c| c.allow_incoming)
            .unwrap_or(true);

        if open_succeeded && bt_connected {
            opened_by_app.insert(id.to_string());
            ensure_a2dp_capture_unmuted_and_full_volume(&dev_name);
            ensure_a2dp_render_session_unmuted(&dev_name);
            let peak_active =
                matches!(read_a2dp_capture_peak(&dev_name), Some((true, pk)) if pk > 0.0001);

            let mut connected_name = None;
            if let Some(dev) = g.devices.get_mut(id) {
                dev.status = ConnectionStatus::Connected;
                dev.active_codec = String::from("SBC (Native)");
                dev.audio_signal_active = peak_active;
                connected_name = Some(dev.name.clone());
                if mic_hfp {
                    hfp_sync = Some((id.to_string(), dev.container_id.clone(), true));
                }
            }
            if let Some(n) = connected_name {
                g.status_banner = format!("Connected to {n}");
            }
        } else {
            opened_by_app.remove(id);
            if let Some(dev) = g.devices.get_mut(id) {
                dev.status = if allow_in && active_conns.contains_key(id) {
                    ConnectionStatus::Listening
                } else {
                    ConnectionStatus::Disconnected
                };
                dev.audio_signal_active = false;
            }
            match open_res {
                Ok(res) => match res.Status() {
                    Ok(AudioPlaybackConnectionOpenResultStatus::DeniedBySystem) => {
                        g.status_banner = String::from("Connection denied by system");
                    }
                    Ok(AudioPlaybackConnectionOpenResultStatus::RequestTimedOut) => {
                        g.status_banner =
                            String::from("Timed out — ensure phone Bluetooth is on and in range");
                    }
                    Ok(AudioPlaybackConnectionOpenResultStatus::Success) => {
                        g.status_banner =
                            String::from("Phone is not connected over Bluetooth");
                    }
                    _ => {
                        g.status_banner =
                            String::from("Phone unavailable or not in Bluetooth range");
                    }
                },
                Err(e) => {
                    g.status_banner = format!("OpenAsync error: {e}");
                }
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
    opened_by_app: &mut HashSet<String>,
    auto_rehandshook: &mut HashSet<String>,
    hfp_tx: &Sender<HfpCommand>,
) {
    opened_by_app.remove(id);
    auto_rehandshook.remove(id);
    if let Some(conn) = active_conns.remove(id) {
        close_conn(&conn);
    }
    cooldowns.insert(id.to_string(), Instant::now() + Duration::from_secs(4));

    let mut container_id = String::new();
    {
        let mut g = state.lock().unwrap();
        if let Some(dev) = g.devices.get_mut(id) {
            dev.status = ConnectionStatus::Cooldown;
            dev.audio_signal_active = false;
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

#[allow(clippy::too_many_arguments)]
fn reconcile_all_devices(
    state: &AppStateHandle,
    active_conns: &mut HashMap<String, AudioPlaybackConnection>,
    cooldowns: &HashMap<String, Instant>,
    opened_by_app: &mut HashSet<String>,
    auto_rehandshook: &mut HashSet<String>,
    int_tx: &Sender<InternalEvent>,
    hfp_tx: &Sender<HfpCommand>,
) {
    let snapshot: Vec<(String, String, BackendKind, bool, ConnectionStatus, bool)> = {
        let g = state.lock().unwrap();
        g.devices
            .values()
            .filter_map(|d| {
                let cfg = g.config.devices.get(&d.id)?;
                Some((
                    d.id.clone(),
                    d.name.clone(),
                    cfg.backend,
                    cfg.allow_incoming,
                    d.status,
                    d.audio_signal_active,
                ))
            })
            .collect()
    };

    let mut changed = false;
    for (id, name, backend, allow_incoming, cur_status, cur_sig) in snapshot {
        if backend != BackendKind::WindowsNative || cooldowns.contains_key(&id) {
            continue;
        }
        let bt_conn = is_bt_device_connected(&id);
        let apc_open = active_conns
            .get(&id)
            .and_then(|c| c.State().ok())
            .map(|s| s == AudioPlaybackConnectionState::Opened)
            .unwrap_or(false);

        if bt_conn && allow_incoming && (!apc_open || !opened_by_app.contains(&id)) {
            // Phone connected passively -> actively call OpenAsync() so Windows routes audio!
            connect_device(
                &id,
                false,
                state,
                active_conns,
                opened_by_app,
                auto_rehandshook,
                int_tx,
                hfp_tx,
            );
            continue;
        }

        let target_status = if bt_conn && apc_open {
            ConnectionStatus::Connected
        } else if allow_incoming && active_conns.contains_key(&id) {
            ConnectionStatus::Listening
        } else {
            ConnectionStatus::Disconnected
        };

        let target_sig = if target_status == ConnectionStatus::Connected {
            ensure_a2dp_capture_unmuted_and_full_volume(&name);
            matches!(read_a2dp_capture_peak(&name), Some((true, pk)) if pk > 0.0001)
        } else {
            if !bt_conn {
                opened_by_app.remove(&id);
                auto_rehandshook.remove(&id);
            }
            false
        };

        if target_status != cur_status || target_sig != cur_sig {
            let mut g = state.lock().unwrap();
            if let Some(dev) = g.devices.get_mut(&id) {
                dev.status = target_status;
                dev.audio_signal_active = target_sig;
                changed = true;
            }
        }
    }

    if changed {
        notify_ui(state);
    }
}

pub fn probe_device_selector() -> Result<String, String> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    AudioPlaybackConnection::GetDeviceSelector()
        .map(|s| s.to_string())
        .map_err(|e| format!("{e}"))
}

pub fn probe_paired_a2dp_devices() -> Vec<String> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let mut out = Vec::new();
    let Ok(sel) = AudioPlaybackConnection::GetDeviceSelector() else {
        return out;
    };
    let Ok(op) = DeviceInformation::FindAllAsyncAqsFilter(&sel) else {
        return out;
    };
    let Ok(list) = op.get() else {
        return out;
    };
    let count = list.Size().unwrap_or(0);
    for i in 0..count {
        if let Ok(di) = list.GetAt(i) {
            let name = di.Name().map(|s| s.to_string()).unwrap_or_default();
            let id = di.Id().map(|s| s.to_string()).unwrap_or_default();
            let bt_conn = is_bt_device_connected(&id);
            let apc_state = AudioPlaybackConnection::TryCreateFromId(&HSTRING::from(id.as_str()))
                .and_then(|c| c.State())
                .map(|s| {
                    if s == AudioPlaybackConnectionState::Opened {
                        "Opened"
                    } else {
                        "Closed"
                    }
                })
                .unwrap_or("Err");
            out.push(format!("{name}: bt_connected={bt_conn}, apc_state={apc_state}"));
        }
    }
    out
}
