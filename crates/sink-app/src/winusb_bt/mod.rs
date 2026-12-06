pub mod audio_out;
pub mod avdtp;
pub mod avrcp;
pub mod bip;
pub mod codecs;
pub mod dongle;
pub mod hci;
pub mod l2cap;
pub mod sdp;

use crate::config::{AppConfig, PreferredCodec};
use crate::events::{
    notify_ui, AppStateHandle, ConnectionStatus, DiscoveredDevice, MediaCommand, WinUsbCommand,
};
use crate::volume_sync;
use audio_out::AudioOutputWorker;
use avdtp::{strip_rtp_header, AvdtpSession, NegotiatedCodec};
use avrcp::{build_passthrough_pair, AvrcpEngine};
use bip::BipCoverArtClient;
use codecs::{aac::AacDecoder, aptx::AptxDecoder, ldac::LdacDecoder, sbc::SbcDecoder};
use dongle::{scan_winusb_dongle, UsbBtTransport};
use futures_lite::future::{block_on, or};
use l2cap::{
    AclReassembler, ChannelKind, L2capMux, CID_SIGNALING, PSM_AVCTP, PSM_AVDTP, PSM_SDP,
};
use nusb::transfer::{Queue, RequestBuffer};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::future::poll_fn;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

struct WinUsbLogger {
    file: Option<std::fs::File>,
    start: Instant,
    state: Option<AppStateHandle>,
}

impl WinUsbLogger {
    fn log_path() -> PathBuf {
        AppConfig::config_path()
            .parent()
            .map(|p| p.join("winusb.log"))
            .unwrap_or_else(|| std::env::temp_dir().join("winusb.log"))
    }

    fn open_fresh_with_state(state: Option<AppStateHandle>) -> Self {
        let path = Self::log_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .ok();
        let mut s = Self {
            file,
            start: Instant::now(),
            state,
        };
        s.line("WinUSB session log initialized");
        s
    }

    fn line(&mut self, msg: &str) {
        let ms = self.start.elapsed().as_millis();
        let formatted = format!("[{ms:>7}ms] {msg}");
        if let Some(ref mut f) = self.file {
            let _ = writeln!(f, "{formatted}");
            let _ = f.flush();
        }
        if let Some(ref st) = self.state {
            if let Ok(mut g) = st.try_lock() {
                g.push_debug_log(formatted);
            }
        }
    }
}

pub fn spawn_winusb_worker(
    state: AppStateHandle,
    media_tx: Sender<MediaCommand>,
) -> Sender<WinUsbCommand> {
    let (tx, rx) = mpsc::channel::<WinUsbCommand>();

    std::thread::Builder::new()
        .name("winusb-bt-worker".into())
        .spawn(move || {
            worker_loop(state, rx, media_tx);
        })
        .expect("spawn winusb-bt-worker");

    tx
}

fn refresh_dongle_status(state: &AppStateHandle) -> bool {
    let summary = scan_winusb_dongle();
    let detected = summary.detected;
    {
        let mut g = state.lock().unwrap();
        g.dongle.detected = summary.detected;
        g.dongle.description = summary.description;
    }
    notify_ui(state);
    detected
}

fn worker_loop(
    state: AppStateHandle,
    rx: Receiver<WinUsbCommand>,
    media_tx: Sender<MediaCommand>,
) {
    let initial_detected = refresh_dongle_status(&state);
    let rx = Arc::new(Mutex::new(rx));
    let mut pending_cmd: Option<WinUsbCommand> = if initial_detected {
        let g = state.lock().unwrap();
        let dev_cfg = g
            .config
            .last_selected_device_id
            .as_ref()
            .and_then(|id| g.config.devices.get(id))
            .or_else(|| g.config.devices.values().next());
        let preferred_codec = dev_cfg
            .map(|c| c.preferred_codec)
            .unwrap_or(PreferredCodec::AutoBest);
        let sync_volume = dev_cfg.map(|c| c.sync_volume).unwrap_or(true);
        Some(WinUsbCommand::Listen {
            preferred_codec,
            sync_volume,
        })
    } else {
        None
    };

    loop {
        let cmd = match pending_cmd.take() {
            Some(c) => c,
            None => match rx.lock().unwrap().recv() {
                Ok(c) => c,
                Err(_) => break,
            },
        };
        match cmd {
            WinUsbCommand::Connect {
                device_id,
                mac_address,
                preferred_codec,
                sync_volume,
            } => {
                pending_cmd = run_winusb_session(
                    &state,
                    &rx,
                    &media_tx,
                    Some((device_id, mac_address)),
                    preferred_codec,
                    sync_volume,
                );
                refresh_dongle_status(&state);
            }
            WinUsbCommand::Listen {
                preferred_codec,
                sync_volume,
            } => {
                pending_cmd = run_winusb_session(
                    &state,
                    &rx,
                    &media_tx,
                    None,
                    preferred_codec,
                    sync_volume,
                );
                refresh_dongle_status(&state);
            }
            WinUsbCommand::RescanDongle => {
                refresh_dongle_status(&state);
            }
            WinUsbCommand::DisconnectAll => {
                refresh_dongle_status(&state);
            }
            WinUsbCommand::SendAvrcpPassThrough(_)
            | WinUsbCommand::SetPreferredCodec(_)
            | WinUsbCommand::SetVolumeSync(_)
            | WinUsbCommand::RestartAudio => {}
        }
    }
}

struct AsyncWakeQueue<T> {
    inner: Mutex<(VecDeque<T>, Option<Waker>)>,
}

impl<T> AsyncWakeQueue<T> {
    fn new() -> Self {
        Self {
            inner: Mutex::new((VecDeque::new(), None)),
        }
    }

    fn push(&self, item: T) {
        let mut guard = self.inner.lock().unwrap();
        guard.0.push_back(item);
        if let Some(w) = guard.1.take() {
            w.wake();
        }
    }

    async fn next(&self) -> T {
        poll_fn(|cx| {
            let mut guard = self.inner.lock().unwrap();
            if let Some(item) = guard.0.pop_front() {
                Poll::Ready(item)
            } else {
                guard.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
}

enum SessionEvent {
    Cmd(WinUsbCommand),
    HciEvent(Vec<u8>),
    AclIn(Vec<u8>),
    Tick,
    Error(String),
}

fn send_hci_sync(
    transport: &UsbBtTransport,
    hci_q: &mut Queue<RequestBuffer>,
    evt_buf_len: usize,
    opcode: u16,
    params: &[u8],
    timeout_ms: u64,
) -> Result<Vec<u8>, String> {
    transport.send_hci_command(opcode, params)?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let timer_q = Arc::new(AsyncWakeQueue::<()>::new());
    let done_flag = Arc::new(AtomicBool::new(false));
    let timer_q_bg = timer_q.clone();
    let done_bg = done_flag.clone();
    std::thread::spawn(move || {
        let step = Duration::from_millis(25);
        while !done_bg.load(Ordering::Relaxed) {
            if Instant::now() >= deadline {
                timer_q_bg.push(());
                break;
            }
            std::thread::sleep(step);
        }
    });

    enum WaitRes {
        Evt(nusb::transfer::Completion<Vec<u8>>),
        TimedOut,
    }

    let res = loop {
        if Instant::now() >= deadline {
            break Err(format!("HCI command 0x{opcode:04X} timed out"));
        }
        let outcome = block_on(or(
            async {
                timer_q.next().await;
                WaitRes::TimedOut
            },
            async {
                let comp = hci_q.next_complete().await;
                hci_q.submit(RequestBuffer::new(evt_buf_len));
                WaitRes::Evt(comp)
            },
        ));
        match outcome {
            WaitRes::TimedOut => {
                break Err(format!("HCI command 0x{opcode:04X} timed out"));
            }
            WaitRes::Evt(comp) => {
                if let Err(e) = comp.status {
                    break Err(format!("HCI read error during 0x{opcode:04X}: {e}"));
                }
                let evt = comp.data;
                if evt.len() >= 6 && evt[0] == 0x0E {
                    let rsp_op = u16::from_le_bytes([evt[3], evt[4]]);
                    if rsp_op == opcode {
                        let status = evt[5];
                        if status != 0x00 {
                            break Err(format!(
                                "HCI command 0x{opcode:04X} failed status=0x{status:02X}"
                            ));
                        }
                        break Ok(evt);
                    }
                }
            }
        }
    };
    done_flag.store(true, Ordering::Relaxed);
    res
}

fn fmt_hex_prefix(data: &[u8], max: usize) -> String {
    let take = data.len().min(max);
    let mut s: String = data[..take]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    if data.len() > take {
        s.push_str("...");
    }
    s
}

fn find_rtl8761b_firmware() -> Option<PathBuf> {
    let repo = PathBuf::from(r"C:\Windows\System32\DriverStore\FileRepository");
    if let Ok(entries) = fs::read_dir(&repo) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.starts_with("rtkfilter.inf") {
                let candidate = entry
                    .path()
                    .join("rtl8761b_mp_chip_bt40_fw_asic_rom_patch_new.dll");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    for p in [
        r"C:\Windows\System32\drivers\rtl8761b_mp_chip_bt40_fw_asic_rom_patch_new.dll",
        r"C:\Windows\System32\drivers\rtl8761b_fw.bin",
    ] {
        let candidate = PathBuf::from(p);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn ensure_rtl_firmware_loaded(
    transport: &UsbBtTransport,
    hci_q: &mut Queue<RequestBuffer>,
    evt_buf_len: usize,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let ver_evt = send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_READ_LOCAL_VERSION_INFO,
        &[],
        1500,
    )?;
    if ver_evt.len() < 14 {
        return Ok(());
    }
    let manufacturer = u16::from_le_bytes([ver_evt[10], ver_evt[11]]);
    let lmp_subver = u16::from_le_bytes([ver_evt[12], ver_evt[13]]);
    log(&format!(
        "LocalVersion: mfr=0x{manufacturer:04X} lmp_subver=0x{lmp_subver:04X}"
    ));

    if manufacturer != 0x005D || lmp_subver != 0x8761 {
        return Ok(());
    }

    let rom_evt = send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::RTL_READ_ROM_VERSION,
        &[],
        1500,
    )?;
    let rom_ver = rom_evt.get(6).copied().unwrap_or(0);
    let fw_path = find_rtl8761b_firmware().ok_or_else(|| {
        String::from(
            "RTL8761B unpatched ROM detected, but Realtek firmware (rtl8761b_mp_chip_bt40_fw_asic_rom_patch_new.dll) was not found in DriverStore or System32\\drivers",
        )
    })?;
    let fw_bytes = fs::read(&fw_path)
        .map_err(|e| format!("Failed reading Realtek firmware {}: {e}", fw_path.display()))?;
    let (fw_ver, patch) = hci::parse_rtl_epatch(&fw_bytes, rom_ver)?;

    const RTL_FRAG_LEN: usize = 252;
    let total_chunks = (patch.len() + RTL_FRAG_LEN - 1) / RTL_FRAG_LEN;
    let mut seq: u8 = 0;
    for (i, chunk) in patch.chunks(RTL_FRAG_LEN).enumerate() {
        seq = seq.wrapping_add(1);
        if seq >= 0x80 {
            seq = 1;
        }
        let idx_byte = if i + 1 == total_chunks {
            0x80 | seq
        } else {
            seq
        };
        let mut payload = Vec::with_capacity(1 + chunk.len());
        payload.push(idx_byte);
        payload.extend_from_slice(chunk);
        send_hci_sync(
            transport,
            hci_q,
            evt_buf_len,
            hci::RTL_DOWNLOAD_CMD,
            &payload,
            2000,
        )?;
    }
    log(&format!(
        "RTL8761B firmware downloaded ({total_chunks} chunks, fw_ver=0x{fw_ver:08X})"
    ));

    send_hci_sync(transport, hci_q, evt_buf_len, hci::HCI_RESET, &[], 2000)?;
    let post_ver = send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_READ_LOCAL_VERSION_INFO,
        &[],
        1500,
    )?;
    if post_ver.len() >= 14 {
        let new_mfr = u16::from_le_bytes([post_ver[10], post_ver[11]]);
        let new_subver = u16::from_le_bytes([post_ver[12], post_ver[13]]);
        log(&format!(
            "LocalVersion post-patch: mfr=0x{new_mfr:04X} lmp_subver=0x{new_subver:04X}"
        ));
    }

    Ok(())
}

pub fn init_controller_discoverable(
    transport: &UsbBtTransport,
    hci_q: &mut Queue<RequestBuffer>,
    evt_buf_len: usize,
    log: &mut dyn FnMut(&str),
) -> Result<String, String> {
    transport.ensure_qca_firmware_loaded(log)?;

    log("HCI_RESET...");
    send_hci_sync(transport, hci_q, evt_buf_len, hci::HCI_RESET, &[], 2000)?;

    ensure_rtl_firmware_loaded(transport, hci_q, evt_buf_len, log)?;

    log("HCI_READ_BD_ADDR...");
    let bd_evt = send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_READ_BD_ADDR,
        &[],
        1500,
    )?;
    let local_bd_addr = if bd_evt.len() >= 12 {
        hci::format_bd_addr_le(&bd_evt[6..12])
    } else {
        String::from("Unknown")
    };
    log(&format!("BD_ADDR={local_bd_addr}"));

    log("HCI_READ_BUFFER_SIZE...");
    send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_READ_BUFFER_SIZE,
        &[],
        1500,
    )?;

    log("HCI_SET_EVENT_MASK...");
    send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_SET_EVENT_MASK,
        &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xBF, 0x3D],
        1500,
    )?;

    log("HCI_WRITE_LOCAL_NAME...");
    send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_WRITE_LOCAL_NAME,
        &hci::build_write_local_name("A2DP Audio Sink"),
        1500,
    )?;

    log("HCI_WRITE_CLASS_OF_DEVICE...");
    send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_WRITE_CLASS_OF_DEVICE,
        &hci::build_write_cod_audio_sink(),
        1500,
    )?;

    log("HCI_WRITE_INQUIRY_MODE...");
    send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_WRITE_INQUIRY_MODE,
        &[0x02],
        1500,
    )?;

    log("HCI_WRITE_EXTENDED_INQUIRY_RESPONSE...");
    send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_WRITE_EXTENDED_INQUIRY_RESPONSE,
        &hci::build_eir_audio_sink("A2DP Audio Sink"),
        1500,
    )?;

    log("HCI_WRITE_SIMPLE_PAIRING_MODE...");
    send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_WRITE_SIMPLE_PAIRING_MODE,
        &[0x01],
        1500,
    )?;

    log("HCI_WRITE_DEFAULT_LINK_POLICY_SETTINGS...");
    send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_WRITE_DEFAULT_LINK_POLICY_SETTINGS,
        &[0x05, 0x00],
        1500,
    )?;

    log("HCI_WRITE_SCAN_ENABLE (0x03)...");
    send_hci_sync(
        transport,
        hci_q,
        evt_buf_len,
        hci::HCI_WRITE_SCAN_ENABLE,
        &[0x03],
        1500,
    )?;
    log("ScanEnable=0x03 OK");

    Ok(local_bd_addr)
}

pub fn probe_winusb_controller() -> Result<String, String> {
    let transport = UsbBtTransport::open_first()?;
    let iface = transport.clone_interface();
    let evt_mps = transport.evt_max_pkt.max(8);
    let evt_buf_len = ((260 + evt_mps - 1) / evt_mps) * evt_mps;
    let mut hci_q = iface.interrupt_in_queue(transport.evt_ep);
    hci_q.submit(RequestBuffer::new(evt_buf_len));
    hci_q.submit(RequestBuffer::new(evt_buf_len));

    let mut steps = Vec::new();
    let res = init_controller_discoverable(&transport, &mut hci_q, evt_buf_len, &mut |line| {
        steps.push(line.to_string());
    });
    if res.is_ok() {
        let _ = send_hci_sync(
            &transport,
            &mut hci_q,
            evt_buf_len,
            hci::HCI_WRITE_SCAN_ENABLE,
            &[0x00],
            1500,
        );
    }
    hci_q.cancel_all();

    match res {
        Ok(mac) => Ok(format!(
            "VID:PID={:04X}:{:04X} BD_ADDR={mac} ({})",
            transport.vid,
            transport.pid,
            steps.join("; ")
        )),
        Err(e) => Err(format!(
            "VID:PID={:04X}:{:04X} failed: {e} ({})",
            transport.vid,
            transport.pid,
            steps.join("; ")
        )),
    }
}

fn publish_avrcp_meta(
    media_tx: &Sender<MediaCommand>,
    engine: &AvrcpEngine,
    playing: bool,
    art_encoded: Option<Vec<u8>>,
) {
    let _ = media_tx.send(MediaCommand::UpdateDongleMetadata {
        active: true,
        title: engine.meta.title.clone(),
        artist: engine.meta.artist.clone(),
        album: engine.meta.album.clone(),
        playing,
        art_encoded,
    });
}

fn clear_avrcp_meta(media_tx: &Sender<MediaCommand>) {
    let _ = media_tx.send(MediaCommand::UpdateDongleMetadata {
        active: false,
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        playing: false,
        art_encoded: None,
    });
}

fn send_to_avctp(transport: &UsbBtTransport, l2cap: &L2capMux, handle: u16, pdu: &[u8]) {
    if let Some(ch) = l2cap
        .channels
        .values()
        .find(|c| c.kind == ChannelKind::Avctp && c.remote_cid != 0)
    {
        let _ = transport.send_acl_data(handle, &L2capMux::wrap_pdu(ch.remote_cid, pdu));
    }
}

fn mark_peer_connected(
    state: &AppStateHandle,
    target_dev_id: Option<&String>,
    peer_mac: &str,
    codec_label: &str,
) -> String {
    let mut g = state.lock().unwrap();
    g.dongle.connected_mac = Some(peer_mac.to_uppercase());
    g.dongle.active_codec = codec_label.to_string();

    let matched_id = target_dev_id.cloned().or_else(|| {
        g.devices
            .iter()
            .find(|(_, d)| d.mac_address.eq_ignore_ascii_case(peer_mac))
            .map(|(id, _)| id.clone())
    });

    if let Some(did) = matched_id {
        if let Some(d) = g.devices.get_mut(&did) {
            d.status = ConnectionStatus::Connected;
            d.connected_via_winusb = true;
            d.active_codec = format!("{codec_label} (WinUSB)");
        }
        return did;
    }

    let synth_id = format!("WINUSB\\{peer_mac}");
    let name = g
        .config
        .devices
        .values()
        .find(|c| c.mac_address.eq_ignore_ascii_case(peer_mac) && !c.name.is_empty())
        .map(|c| c.name.clone())
        .unwrap_or_else(|| format!("Bluetooth Device ({peer_mac})"));
    g.devices.insert(
        synth_id.clone(),
        DiscoveredDevice {
            id: synth_id.clone(),
            name,
            mac_address: peer_mac.to_string(),
            container_id: String::new(),
            is_present: true,
            status: ConnectionStatus::Connected,
            connected_via_winusb: true,
            active_codec: format!("{codec_label} (WinUSB)"),
            hfp_status: String::from("Off"),
            audio_signal_active: false,
        },
    );
    synth_id
}

fn mark_peer_disconnected(state: &AppStateHandle, dev_id: Option<&str>) {
    let mut g = state.lock().unwrap();
    g.dongle.synced_volume_pct = None;
    g.dongle.connected_mac = None;
    g.dongle.active_codec = String::from("None");
    g.telemetry.bitrate_kbps = 0;
    g.telemetry.packets_per_sec = 0;
    g.telemetry.peak_level = 0.0;
    g.telemetry.avrcp_ready = false;
    g.telemetry.decoder_synced = false;
    if let Some(did) = dev_id {
        if let Some(d) = g.devices.get_mut(did) {
            d.status = ConnectionStatus::Disconnected;
            d.connected_via_winusb = false;
            d.audio_signal_active = false;
            d.active_codec = String::from("SBC (Native)");
        }
    }
}

fn run_winusb_session(
    state: &AppStateHandle,
    rx: &Arc<Mutex<Receiver<WinUsbCommand>>>,
    media_tx: &Sender<MediaCommand>,
    target: Option<(String, String)>,
    preferred_codec: PreferredCodec,
    sync_volume: bool,
) -> Option<WinUsbCommand> {
    let mut logger = WinUsbLogger::open_fresh_with_state(Some(state.clone()));
    let target_dev_id = target.as_ref().map(|(id, _)| id.clone());
    let target_bd_addr = if let Some((ref dev_id, ref mac)) = target {
        match hci::parse_mac(mac) {
            Some(addr) => Some(addr),
            None => {
                logger.line(&format!("Invalid MAC address '{mac}' for {dev_id}"));
                let mut g = state.lock().unwrap();
                g.status_banner = format!("WinUSB: invalid MAC address for {dev_id}");
                if let Some(d) = g.devices.get_mut(dev_id) {
                    d.status = ConnectionStatus::Disconnected;
                }
                notify_ui(state);
                return None;
            }
        }
    } else {
        None
    };

    let transport = match UsbBtTransport::open_first() {
        Ok(t) => t,
        Err(e) => {
            logger.line(&format!("open_first failed: {e}"));
            let mut g = state.lock().unwrap();
            g.status_banner = e;
            if let Some(ref did) = target_dev_id {
                if let Some(d) = g.devices.get_mut(did) {
                    d.status = ConnectionStatus::Disconnected;
                }
            }
            notify_ui(state);
            return None;
        }
    };
    logger.line(&format!(
        "Opened WinUSB device {:04X}:{:04X}",
        transport.vid, transport.pid
    ));

    {
        let mut g = state.lock().unwrap();
        if let Some(ref did) = target_dev_id {
            if let Some(d) = g.devices.get_mut(did) {
                d.status = ConnectionStatus::Connecting;
            }
        }
        g.status_banner = String::from("WinUSB: initializing Bluetooth controller...");
        g.dongle.synced_volume_pct = None;
    }
    notify_ui(state);

    let iface = transport.clone_interface();
    let evt_mps = transport.evt_max_pkt.max(8);
    let evt_buf_len = ((260 + evt_mps - 1) / evt_mps) * evt_mps;
    let acl_mps = transport.acl_in_max_pkt.max(16);
    let acl_buf_len = ((1024 + acl_mps - 1) / acl_mps) * acl_mps;

    let mut hci_q = iface.interrupt_in_queue(transport.evt_ep);
    hci_q.submit(RequestBuffer::new(evt_buf_len));
    hci_q.submit(RequestBuffer::new(evt_buf_len));

    let local_bd_addr = match init_controller_discoverable(
        &transport,
        &mut hci_q,
        evt_buf_len,
        &mut |msg| logger.line(msg),
    ) {
        Ok(addr) => addr,
        Err(err) => {
            logger.line(&format!("Controller init failed: {err}"));
            hci_q.cancel_all();
            let mut g = state.lock().unwrap();
            g.status_banner = format!("WinUSB init failed: {err}");
            if let Some(ref did) = target_dev_id {
                if let Some(d) = g.devices.get_mut(did) {
                    d.status = ConnectionStatus::Disconnected;
                }
            }
            notify_ui(state);
            return None;
        }
    };

    {
        let mut g = state.lock().unwrap();
        g.telemetry.backend = String::from("WinUSB 2nd Dongle");
        g.telemetry.dongle_vid_pid = format!("{:04X}:{:04X}", transport.vid, transport.pid);
        g.telemetry.dongle_bd_addr = local_bd_addr.clone();
    }

    if let Some(bd_addr) = target_bd_addr {
        let target_mac = target.as_ref().map(|t| t.1.as_str()).unwrap_or("");
        logger.line(&format!("Initiating HCI_CREATE_CONNECTION to {target_mac}"));
        let mut g = state.lock().unwrap();
        g.status_banner = format!("WinUSB ({local_bd_addr}): connecting to {target_mac}...");
        drop(g);
        notify_ui(state);
        if let Err(e) = transport.send_hci_command(
            hci::HCI_CREATE_CONNECTION,
            &hci::build_create_connection(bd_addr),
        ) {
            logger.line(&format!("HCI_CREATE_CONNECTION send failed: {e}"));
        }
    } else {
        let mut g = state.lock().unwrap();
        g.status_banner = format!(
            "WinUSB ({local_bd_addr}): discoverable as 'A2DP Audio Sink' — pair from phone"
        );
        drop(g);
        notify_ui(state);
    }

    let mut acl_q = iface.bulk_in_queue(transport.acl_in_ep);
    for _ in 0..8 {
        acl_q.submit(RequestBuffer::new(acl_buf_len));
    }

    let cmd_q = Arc::new(AsyncWakeQueue::<SessionEvent>::new());
    let stop_flag = Arc::new(AtomicBool::new(false));

    let audio_out = AudioOutputWorker::spawn();
    match audio_out.initial_status() {
        Ok(summary) => {
            logger.line(&format!("WASAPI render thread ready: {summary}"));
            let mut g = state.lock().unwrap();
            g.telemetry.wasapi_format = summary.clone();
        }
        Err(e) => {
            logger.line(&format!("WASAPI open_default FAILED: {e}"));
            let mut g = state.lock().unwrap();
            g.telemetry.wasapi_format = format!("Error: {e}");
        }
    }
    let mut l2cap = L2capMux::new();
    let mut reassembler = AclReassembler::default();
    let mut avdtp = AvdtpSession::new(preferred_codec);
    let mut sbc_dec = SbcDecoder::new();
    let mut aptx_dec = AptxDecoder::new(false);
    let mut aptx_hd_dec = AptxDecoder::new(true);
    let mut aac_dec = AacDecoder::new(44100);
    let mut ldac_dec = LdacDecoder::new();
    let init_vol = volume_sync::get_system_volume_avrcp().unwrap_or(64);
    let mut avrcp = AvrcpEngine::new(sync_volume, init_vol);

    let mut acl_handle: Option<u16> = None;
    let mut active_dev_id: Option<String> = target_dev_id.clone();
    let mut active_peer_mac = target.as_ref().map(|(_, m)| m.clone()).unwrap_or_default();
    let mut avctp_initialized = false;
    let mut outbound_l2cap_started = false;
    let mut sdp_client_queried = false;
    let mut sdp_req_sent = false;
    let mut bip_psm: Option<u16> = None;
    let mut bip_connect_started = false;
    let mut bip_connected_flag = false;
    let mut bip_client = BipCoverArtClient::new();
    let mut last_art_handle = String::new();
    let mut current_art_bytes: Option<Vec<u8>> = None;
    let mut last_synced_vol = init_vol;
    let mut last_remote_vol_applied = Instant::now() - Duration::from_secs(2);
    let mut passthrough_txn: u8 = 0;
    let mut last_streaming = false;
    let mut media_pkt_count: u64 = 0;
    let mut win_bytes: u64 = 0;
    let mut win_pkts: u64 = 0;
    let mut win_peak: f32 = 0.0;
    let mut last_synced_flag = false;
    let mut last_telemetry_flush = Instant::now();
    let mut next_cmd: Option<WinUsbCommand> = None;

    std::thread::scope(|scope| {
        let stop_tick = stop_flag.clone();
        let q_tick = cmd_q.clone();
        let rx_tick = rx.clone();
        let _ = std::thread::Builder::new()
            .name("winusb-cmd-tick".into())
            .spawn_scoped(scope, move || {
                let mut last_tick = Instant::now();
                while !stop_tick.load(Ordering::Relaxed) {
                    let res = rx_tick.lock().unwrap().recv_timeout(Duration::from_millis(10));
                    match res {
                        Ok(c) => q_tick.push(SessionEvent::Cmd(c)),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    if last_tick.elapsed() >= Duration::from_millis(120) {
                        last_tick = Instant::now();
                        q_tick.push(SessionEvent::Tick);
                    }
                }
            });

        logger.line("Entered main WinUSB event loop");
        'session: loop {
            let ev = block_on(or(
                cmd_q.next(),
                or(
                    async {
                        let comp = hci_q.next_complete().await;
                        hci_q.submit(RequestBuffer::new(evt_buf_len));
                        match comp.status {
                            Ok(()) => SessionEvent::HciEvent(comp.data),
                            Err(e) => SessionEvent::Error(format!("HCI IN failed: {e}")),
                        }
                    },
                    async {
                        let comp = acl_q.next_complete().await;
                        acl_q.submit(RequestBuffer::new(acl_buf_len));
                        match comp.status {
                            Ok(()) => SessionEvent::AclIn(comp.data),
                            Err(e) => SessionEvent::Error(format!("ACL IN failed: {e}")),
                        }
                    },
                ),
            ));

            match ev {
                SessionEvent::Cmd(c) => {
                    if let WinUsbCommand::SetPreferredCodec(codec) = c {
                        avdtp.preferred = codec;
                        logger.line(&format!(
                            "Codec preference changed to {} (connected={})",
                            codec.label(),
                            acl_handle.is_some()
                        ));
                        if let Some(h) = acl_handle {
                            if !active_peer_mac.is_empty() {
                                let mut p = Vec::with_capacity(3);
                                p.extend_from_slice(&h.to_le_bytes());
                                p.push(0x13);
                                let _ = transport.send_hci_command(hci::HCI_DISCONNECT, &p);
                                std::thread::sleep(Duration::from_millis(400));
                                next_cmd = Some(WinUsbCommand::Connect {
                                    device_id: active_dev_id.clone().unwrap_or_default(),
                                    mac_address: active_peer_mac.clone(),
                                    preferred_codec: codec,
                                    sync_volume: avrcp.sync_volume,
                                });
                                break 'session;
                            }
                        }
                        let mut g = state.lock().unwrap();
                        g.status_banner =
                            format!("WinUSB: codec preference set to {}", codec.label());
                        drop(g);
                        notify_ui(state);
                        continue;
                    }
                    if matches!(c, WinUsbCommand::RestartAudio) {
                        sbc_dec.reset();
                        aptx_dec.reset();
                        aptx_hd_dec.reset();
                        aac_dec.reset();
                        ldac_dec.reset();
                        media_pkt_count = 0;
                        let msg = match audio_out.restart() {
                            Ok(summary) => format!("WinUSB WASAPI restarted ({summary})"),
                            Err(e) => format!("WinUSB WASAPI restart failed: {e}"),
                        };
                        logger.line(&msg);
                        let mut g = state.lock().unwrap();
                        g.status_banner = msg;
                        drop(g);
                        notify_ui(state);
                        continue;
                    }
                    if let WinUsbCommand::SendAvrcpPassThrough(op_id) = c {
                        // Immediately flush stale buffered WASAPI audio when pausing or skipping
                        if matches!(op_id, 0x46 | 0x4B | 0x4C) {
                            audio_out.flush();
                        }
                    }
                    match handle_session_cmd(
                        c,
                        &transport,
                        &l2cap,
                        acl_handle,
                        &mut passthrough_txn,
                        &mut avrcp,
                        state,
                    ) {
                        CmdOutcome::Continue => {}
                        CmdOutcome::ExitSession(deferred) => {
                            next_cmd = deferred;
                            break 'session;
                        }
                    }
                }
                SessionEvent::Error(err) => {
                    logger.line(&format!("Session error: {err}"));
                    let mut g = state.lock().unwrap();
                    g.status_banner = format!("WinUSB stopped: {err}");
                    notify_ui(state);
                    break 'session;
                }
                SessionEvent::Tick => {
                    if last_telemetry_flush.elapsed() >= Duration::from_millis(500) {
                        let elapsed_ms = last_telemetry_flush.elapsed().as_millis().max(1) as u64;
                        last_telemetry_flush = Instant::now();
                        let kbps = ((win_bytes * 8) / elapsed_ms) as u32;
                        let pps = ((win_pkts * 1000) / elapsed_ms) as u32;
                        let peak_snap = win_peak;
                        win_bytes = 0;
                        win_pkts = 0;
                        win_peak = 0.0;

                        let mut g = state.lock().unwrap();
                        g.telemetry.backend = String::from("WinUSB 2nd Dongle");
                        g.telemetry.codec = avdtp.active_codec.label().to_string();
                        g.telemetry.sample_rate_hz = avdtp.sample_rate;
                        g.telemetry.bitrate_kbps = kbps;
                        g.telemetry.packets_per_sec = pps;
                        g.telemetry.total_packets = media_pkt_count;
                        g.telemetry.dropped_frames = audio_out.dropped_count();
                        g.telemetry.decoder_synced = last_synced_flag;
                        g.telemetry.peak_level = peak_snap;
                        g.telemetry.avrcp_ready = avctp_initialized;
                        if let Some(ref did) = active_dev_id {
                            if let Some(d) = g.devices.get_mut(did) {
                                d.audio_signal_active = avdtp.streaming && peak_snap > 0.0001;
                            }
                        }
                        drop(g);
                        notify_ui(state);
                    }

                    if !avctp_initialized && l2cap.is_channel_ready(ChannelKind::Avctp) {
                        if let Some(h) = acl_handle {
                            avctp_initialized = true;
                            let cur_vol = volume_sync::get_system_volume_avrcp().unwrap_or(64);
                            avrcp.local_vol_7bit = cur_vol;
                            last_synced_vol = cur_vol;
                            logger.line("AVCTP channel ready; sending initial AVRCP requests");
                            for req in avrcp.initial_ct_requests() {
                                send_to_avctp(&transport, &l2cap, h, &req);
                            }
                            if !sdp_client_queried {
                                sdp_client_queried = true;
                                sdp_req_sent = false;
                                let (_, req_sdp) =
                                    l2cap.build_connect_req(PSM_SDP, ChannelKind::SdpClient);
                                let _ = transport.send_acl_data(h, &req_sdp);
                            }
                            publish_avrcp_meta(
                                media_tx,
                                &avrcp,
                                avdtp.streaming,
                                current_art_bytes.clone(),
                            );
                            if avrcp.sync_volume {
                                let mut g = state.lock().unwrap();
                                g.dongle.synced_volume_pct =
                                    Some(volume_sync::avrcp_to_percent(cur_vol));
                                drop(g);
                                notify_ui(state);
                            }
                        }
                    }

                    if avrcp.sync_volume
                        && avctp_initialized
                        && last_remote_vol_applied.elapsed() >= Duration::from_millis(350)
                    {
                        if let Some(cur) = volume_sync::get_system_volume_avrcp() {
                            if cur != last_synced_vol {
                                last_synced_vol = cur;
                                if let Some(h) = acl_handle {
                                    if let Some(pdu) = avrcp.notify_local_volume_changed(cur) {
                                        send_to_avctp(&transport, &l2cap, h, &pdu);
                                    }
                                }
                                let mut g = state.lock().unwrap();
                                g.dongle.synced_volume_pct =
                                    Some(volume_sync::avrcp_to_percent(cur));
                                drop(g);
                                notify_ui(state);
                            }
                        }
                    }
                }
                SessionEvent::HciEvent(evt) if evt.len() >= 2 => {
                    let code = evt[0];
                    match code {
                        // Connection Complete (0x03)
                        0x03 if evt.len() >= 13 => {
                            let status = evt[2];
                            let h = u16::from_le_bytes([evt[3], evt[4]]);
                            let peer_mac = hci::format_bd_addr_le(&evt[5..11]);
                            logger.line(&format!(
                                "HCI Connection Complete: status=0x{status:02X} handle=0x{h:04X} peer={peer_mac}"
                            ));
                            if status == 0x00 {
                                acl_handle = Some(h);
                                active_peer_mac = peer_mac.clone();
                                outbound_l2cap_started = false;
                                let matched_id = mark_peer_connected(
                                    state,
                                    target_dev_id.as_ref(),
                                    &peer_mac,
                                    avdtp.active_codec.label(),
                                );
                                active_dev_id = Some(matched_id);

                                if target_bd_addr.is_some() {
                                    // Authenticate before opening A2DP/AVRCP L2CAP channels
                                    logger.line("Sending HCI_AUTHENTICATION_REQUESTED");
                                    let _ = transport.send_hci_command(
                                        hci::HCI_AUTHENTICATION_REQUESTED,
                                        &h.to_le_bytes(),
                                    );
                                    let mut g = state.lock().unwrap();
                                    g.status_banner =
                                        format!("WinUSB connected ({peer_mac}) — authenticating...");
                                    drop(g);
                                } else {
                                    let mut g = state.lock().unwrap();
                                    g.status_banner = format!("WinUSB connected ({peer_mac})");
                                    drop(g);
                                }
                                notify_ui(state);
                            } else {
                                let mut g = state.lock().unwrap();
                                if let Some(ref did) = active_dev_id {
                                    if let Some(d) = g.devices.get_mut(did) {
                                        d.status = ConnectionStatus::Disconnected;
                                    }
                                }
                                g.status_banner = if status == 0x06 || status == 0x05 {
                                    format!(
                                        "WinUSB ({local_bd_addr}): stale link key — unpair PC on phone, then pair 'A2DP Audio Sink'"
                                    )
                                } else {
                                    format!(
                                        "WinUSB ({local_bd_addr}): waiting as 'A2DP Audio Sink' (conn status 0x{status:02X})"
                                    )
                                };
                                drop(g);
                                notify_ui(state);
                            }
                        }
                        // Connection Request (0x04)
                        0x04 if evt.len() >= 12 => {
                            let peer_mac = hci::format_bd_addr_le(&evt[2..8]);
                            logger.line(&format!("HCI Connection Request from {peer_mac}"));
                            let mut p = evt[2..8].to_vec();
                            p.push(0x01); // Slave role
                            let _ = transport.send_hci_command(hci::HCI_ACCEPT_CONNECTION_REQ, &p);
                        }
                        // Disconnection Complete (0x05)
                        0x05 if evt.len() >= 6 => {
                            let reason = evt[5];
                            logger.line(&format!("HCI Disconnection Complete: reason=0x{reason:02X}"));
                            acl_handle = None;
                            l2cap = L2capMux::new();
                            reassembler = AclReassembler::default();
                            avdtp = AvdtpSession::new(preferred_codec);
                            sbc_dec.reset();
                            aptx_dec.reset();
                            aptx_hd_dec.reset();
                            aac_dec.reset();
                            ldac_dec.reset();
                            avrcp = AvrcpEngine::new(
                                avrcp.sync_volume,
                                volume_sync::get_system_volume_avrcp().unwrap_or(64),
                            );
                            avctp_initialized = false;
                            outbound_l2cap_started = false;
                            sdp_client_queried = false;
                            sdp_req_sent = false;
                            bip_psm = None;
                            bip_connect_started = false;
                            bip_connected_flag = false;
                            bip_client = BipCoverArtClient::new();
                            last_art_handle.clear();
                            current_art_bytes = None;
                            last_streaming = false;
                            media_pkt_count = 0;
                            clear_avrcp_meta(media_tx);
                            mark_peer_disconnected(state, active_dev_id.as_deref());

                            // Stay discoverable so user can unpair/re-pair immediately without restarting
                            let _ = transport.send_hci_command(hci::HCI_WRITE_SCAN_ENABLE, &[0x03]);
                            let mut g = state.lock().unwrap();
                            if !g.status_banner.contains("Stale phone pairing key") {
                                g.status_banner = format!(
                                    "WinUSB ({local_bd_addr}): disconnected (0x{reason:02X}) — listening as 'A2DP Audio Sink'"
                                );
                            }
                            drop(g);
                            notify_ui(state);
                        }
                        // Authentication Complete (0x06)
                        0x06 if evt.len() >= 5 => {
                            let status = evt[2];
                            let h_bytes = [evt[3], evt[4]];
                            logger.line(&format!("HCI Authentication Complete: status=0x{status:02X}"));
                            if status == 0x00 {
                                let mut enc = vec![h_bytes[0], h_bytes[1], 0x01];
                                let _ = transport
                                    .send_hci_command(hci::HCI_SET_CONNECTION_ENCRYPTION, &mut enc);
                            } else if status == 0x06 || status == 0x05 {
                                let mut g = state.lock().unwrap();
                                g.status_banner = String::from(
                                    "WinUSB: Stale phone pairing key — unpair PC on phone, then pair 'A2DP Audio Sink'",
                                );
                                drop(g);
                                notify_ui(state);
                            }
                        }
                        // Encryption Change (0x08)
                        0x08 if evt.len() >= 6 => {
                            let status = evt[2];
                            let h = u16::from_le_bytes([evt[3], evt[4]]);
                            let enc_enabled = evt[5] != 0x00;
                            logger.line(&format!(
                                "HCI Encryption Change: status=0x{status:02X} handle=0x{h:04X} enc={enc_enabled}"
                            ));
                            if status == 0x00
                                && enc_enabled
                                && target_bd_addr.is_some()
                                && !outbound_l2cap_started
                                && acl_handle == Some(h)
                            {
                                outbound_l2cap_started = true;
                                logger.line("Opening outbound L2CAP AVDTP + AVCTP");
                                let (_, req1) =
                                    l2cap.build_connect_req(PSM_AVDTP, ChannelKind::AvdtpSignal);
                                let _ = transport.send_acl_data(h, &req1);
                                let (_, req2) =
                                    l2cap.build_connect_req(PSM_AVCTP, ChannelKind::Avctp);
                                let _ = transport.send_acl_data(h, &req2);
                            }
                        }
                        // PIN Code Request (0x16)
                        0x16 if evt.len() >= 8 => {
                            let peer_mac = hci::format_bd_addr_le(&evt[2..8]);
                            logger.line(&format!("HCI PIN Code Request from {peer_mac} -> 0000"));
                            let reply = hci::build_pin_code_reply(&evt[2..8], "0000");
                            let _ = transport
                                .send_hci_command(hci::HCI_PIN_CODE_REQUEST_REPLY, &reply);
                        }
                        // Link Key Request (0x17)
                        0x17 if evt.len() >= 8 => {
                            let peer_mac = hci::format_bd_addr_le(&evt[2..8]);
                            let saved = {
                                let g = state.lock().unwrap();
                                g.config
                                    .winusb_link_keys
                                    .get(&peer_mac)
                                    .and_then(|hex| hci::decode_link_key_hex(hex))
                            };
                            if let Some(key) = saved {
                                logger.line(&format!("HCI Link Key Request {peer_mac} -> FOUND"));
                                let reply = hci::build_link_key_reply(&evt[2..8], &key);
                                let _ = transport
                                    .send_hci_command(hci::HCI_LINK_KEY_REQUEST_REPLY, &reply);
                            } else {
                                logger.line(&format!("HCI Link Key Request {peer_mac} -> NEG_REPLY"));
                                let _ = transport.send_hci_command(
                                    hci::HCI_LINK_KEY_REQUEST_NEG_REPLY,
                                    &evt[2..8],
                                );
                            }
                        }
                        // Link Key Notification (0x18)
                        0x18 if evt.len() >= 24 => {
                            let peer_mac = hci::format_bd_addr_le(&evt[2..8]);
                            if let Ok(key) = <[u8; 16]>::try_from(&evt[8..24]) {
                                logger.line(&format!("HCI Link Key Notification: saved key for {peer_mac}"));
                                let hex = hci::encode_link_key_hex(&key);
                                let mut g = state.lock().unwrap();
                                g.config.winusb_link_keys.insert(peer_mac, hex);
                                let _ = g.config.save();
                            }
                        }
                        // IO Capability Request (0x31) -> NoInputNoOutput (0x03), General Bonding No MITM (0x04)
                        0x31 if evt.len() >= 8 => {
                            let peer_mac = hci::format_bd_addr_le(&evt[2..8]);
                            logger.line(&format!("HCI IO Capability Request from {peer_mac} -> General Bonding"));
                            let mut p = evt[2..8].to_vec();
                            p.extend_from_slice(&[0x03, 0x00, 0x04]);
                            let _ =
                                transport.send_hci_command(hci::HCI_IO_CAPABILITY_REQUEST_REPLY, &p);
                        }
                        // User Confirmation Request (0x33) -> Accept
                        0x33 if evt.len() >= 8 => {
                            let peer_mac = hci::format_bd_addr_le(&evt[2..8]);
                            logger.line(&format!("HCI User Confirmation Request from {peer_mac} -> Accept"));
                            let _ = transport.send_hci_command(
                                hci::HCI_USER_CONFIRMATION_REQUEST_REPLY,
                                &evt[2..8],
                            );
                        }
                        0x13 => {} // Ignore noisy Number of Completed Packets
                        _ => {
                            logger.line(&format!(
                                "HCI evt 0x{code:02X} len={} [{}]",
                                evt.len(),
                                fmt_hex_prefix(&evt, 16)
                            ));
                        }
                    }
                }
                SessionEvent::AclIn(raw_acl) => {
                    let Some((h, cid, payload)) = reassembler.push_hci_acl_packet(&raw_acl) else {
                        continue;
                    };
                    if acl_handle != Some(h) {
                        continue;
                    }

                    if cid == CID_SIGNALING {
                        let rsps = l2cap.handle_signaling(&payload);
                        logger.line(&format!(
                            "L2CAP sig in [{}] -> {} rsp",
                            fmt_hex_prefix(&payload, 12),
                            rsps.len()
                        ));
                        for rsp in rsps {
                            let _ = transport.send_acl_data(h, &rsp);
                        }
                        if !avctp_initialized && l2cap.is_channel_ready(ChannelKind::Avctp) {
                            avctp_initialized = true;
                            let cur_vol = volume_sync::get_system_volume_avrcp().unwrap_or(64);
                            avrcp.local_vol_7bit = cur_vol;
                            last_synced_vol = cur_vol;
                            logger.line("AVCTP channel ready; sending initial AVRCP requests");
                            for req in avrcp.initial_ct_requests() {
                                send_to_avctp(&transport, &l2cap, h, &req);
                            }
                            if !sdp_client_queried {
                                sdp_client_queried = true;
                                sdp_req_sent = false;
                                let (_, req_sdp) =
                                    l2cap.build_connect_req(PSM_SDP, ChannelKind::SdpClient);
                                let _ = transport.send_acl_data(h, &req_sdp);
                            }
                            publish_avrcp_meta(media_tx, &avrcp, avdtp.streaming, current_art_bytes.clone());
                            if avrcp.sync_volume {
                                let mut g = state.lock().unwrap();
                                g.dongle.synced_volume_pct =
                                    Some(volume_sync::avrcp_to_percent(cur_vol));
                                drop(g);
                                notify_ui(state);
                            }
                        }
                        if !sdp_req_sent && l2cap.is_channel_ready(ChannelKind::SdpClient) {
                            if let Some(ch) = l2cap
                                .channels
                                .values()
                                .find(|c| c.kind == ChannelKind::SdpClient && c.is_ready())
                            {
                                sdp_req_sent = true;
                                let req = sdp::build_sdp_avrcp_tg_search_attr_req(1);
                                let _ = transport
                                    .send_acl_data(h, &L2capMux::wrap_pdu(ch.remote_cid, &req));
                            }
                        }
                        if !bip_connected_flag && l2cap.is_channel_ready(ChannelKind::BipObex) {
                            if let Some(ch) = l2cap
                                .channels
                                .values()
                                .find(|c| c.kind == ChannelKind::BipObex && c.is_ready())
                            {
                                bip_connected_flag = true;
                                logger.line(&format!(
                                    "BIP L2CAP ERTM ready (remote_cid=0x{:04X} fcs={})",
                                    ch.remote_cid, ch.use_fcs
                                ));
                                for f in bip_client.start_connect(ch.remote_cid, ch.use_fcs) {
                                    let _ = transport.send_acl_data(h, &f);
                                }
                            }
                        }
                        if bip_connect_started
                            && !l2cap
                                .channels
                                .values()
                                .any(|c| c.kind == ChannelKind::BipObex)
                        {
                            bip_connect_started = false;
                            bip_connected_flag = false;
                            bip_client = BipCoverArtClient::new();
                        }
                    } else if let Some(ch) = l2cap.channels.get(&cid).cloned() {
                        match ch.kind {
                            ChannelKind::Sdp => {
                                if let Some(rsp) = sdp::handle_sdp_request(&payload) {
                                    logger.line(&format!(
                                        "SDP req pdu=0x{:02X} len={} [{}] -> rsp len={}",
                                        payload.first().copied().unwrap_or(0),
                                        payload.len(),
                                        fmt_hex_prefix(&payload, 32),
                                        rsp.len()
                                    ));
                                    let _ = transport.send_acl_data(
                                        h,
                                        &L2capMux::wrap_pdu(ch.remote_cid, &rsp),
                                    );
                                } else {
                                    logger.line(&format!(
                                        "SDP unhandled req [{}]",
                                        fmt_hex_prefix(&payload, 16)
                                    ));
                                }
                            }
                            ChannelKind::SdpClient => {
                                let found = sdp::parse_sdp_cover_art_psm(&payload);
                                logger.line(&format!(
                                    "Cover Art SDP response len={} -> BIP PSM={found:?}",
                                    payload.len()
                                ));
                                bip_psm = found;
                                if let Some(disc) = l2cap.build_disconn_req(ch.local_cid) {
                                    let _ = transport.send_acl_data(h, &disc);
                                }
                                // Proactively connect L2CAP BIP OBEX right away so the phone
                                // includes Cover Art Handle (attr 0x08) in GetElementAttributes.
                                if let Some(psm) = bip_psm {
                                    if !bip_connect_started {
                                        bip_connect_started = true;
                                        logger.line(&format!(
                                            "Opening proactive BIP L2CAP connection to PSM=0x{psm:04X}"
                                        ));
                                        let (_, req) =
                                            l2cap.build_connect_req(psm, ChannelKind::BipObex);
                                        let _ = transport.send_acl_data(h, &req);
                                    }
                                }
                            }
                            ChannelKind::BipObex => {
                                let bres = bip_client.on_ertm_pdu(&payload);
                                if let Some(ref msg) = bres.log {
                                    logger.line(msg);
                                }
                                for f in bres.outbound {
                                    let _ = transport.send_acl_data(h, &f);
                                }
                                if bres.just_connected && avctp_initialized {
                                    let req = avrcp.request_element_attributes();
                                    send_to_avctp(&transport, &l2cap, h, &req);
                                }
                                if let Some((_art_handle, bytes)) = bres.completed_art {
                                    current_art_bytes = Some(bytes);
                                    let playing = avrcp.meta.playing || avdtp.streaming;
                                    publish_avrcp_meta(
                                        media_tx,
                                        &avrcp,
                                        playing,
                                        current_art_bytes.clone(),
                                    );
                                }
                            }
                            ChannelKind::AvdtpSignal => {
                                if let Some(rsp) = avdtp.handle_signaling(&payload) {
                                    let _ = transport.send_acl_data(
                                        h,
                                        &L2capMux::wrap_pdu(ch.remote_cid, &rsp),
                                    );
                                    logger.line(&format!(
                                        "AVDTP codec={} sr={} streaming={}",
                                        avdtp.active_codec.label(),
                                        avdtp.sample_rate,
                                        avdtp.streaming
                                    ));
                                    let mut g = state.lock().unwrap();
                                    g.dongle.active_codec = avdtp.active_codec.label().to_string();
                                    if let Some(ref did) = active_dev_id {
                                        if let Some(d) = g.devices.get_mut(did) {
                                            d.active_codec =
                                                format!("{} (WinUSB)", avdtp.active_codec.label());
                                            d.audio_signal_active = avdtp.streaming;
                                        }
                                    }
                                    if !active_peer_mac.is_empty() {
                                        g.status_banner = format!(
                                            "WinUSB {} ({})",
                                            avdtp.active_codec.label(),
                                            active_peer_mac
                                        );
                                    }
                                    drop(g);
                                    notify_ui(state);

                                    if avdtp.streaming != last_streaming {
                                        last_streaming = avdtp.streaming;
                                        if !avdtp.streaming {
                                            audio_out.flush();
                                        }
                                        if avctp_initialized {
                                            publish_avrcp_meta(
                                                media_tx,
                                                &avrcp,
                                                avdtp.streaming,
                                                current_art_bytes.clone(),
                                            );
                                        }
                                        if avdtp.streaming && avctp_initialized {
                                            for req in avrcp.initial_ct_requests() {
                                                send_to_avctp(&transport, &l2cap, h, &req);
                                            }
                                        }
                                    }
                                }
                            }
                            ChannelKind::AvdtpMedia => {
                                media_pkt_count += 1;
                                win_pkts += 1;
                                win_bytes += payload.len() as u64;
                                let mut diag_note = String::new();
                                let mut synced_now = true;
                                let (pcm, out_rate) = match avdtp.active_codec {
                                    NegotiatedCodec::Aptx => {
                                        let (p, synced, dropped) =
                                            aptx_dec.decode_payload_with_stats(&payload);
                                        synced_now = synced;
                                        diag_note = format!(" synced={synced} dropped={dropped}");
                                        (p, avdtp.sample_rate)
                                    }
                                    NegotiatedCodec::Sbc => {
                                        if let Some(media_bytes) = strip_rtp_header(&payload) {
                                            sbc_dec
                                                .decode_a2dp_payload(media_bytes)
                                                .unwrap_or((Vec::new(), avdtp.sample_rate))
                                        } else {
                                            synced_now = false;
                                            (Vec::new(), avdtp.sample_rate)
                                        }
                                    }
                                    NegotiatedCodec::AptxHd => {
                                        if let Some(media_bytes) = strip_rtp_header(&payload) {
                                            let (p, synced, dropped) =
                                                aptx_hd_dec.decode_payload_with_stats(media_bytes);
                                            synced_now = synced;
                                            diag_note =
                                                format!(" synced={synced} dropped={dropped}");
                                            (p, avdtp.sample_rate)
                                        } else {
                                            synced_now = false;
                                            (Vec::new(), avdtp.sample_rate)
                                        }
                                    }
                                    NegotiatedCodec::Aac => {
                                        if let Some(media_bytes) = strip_rtp_header(&payload) {
                                            match aac_dec.decode_latm_payload(media_bytes) {
                                                Ok(v) => v,
                                                Err(e) => {
                                                    synced_now = false;
                                                    diag_note = format!(" err={e}");
                                                    (Vec::new(), avdtp.sample_rate)
                                                }
                                            }
                                        } else {
                                            synced_now = false;
                                            (Vec::new(), avdtp.sample_rate)
                                        }
                                    }
                                    NegotiatedCodec::Ldac => {
                                        if let Some(media_bytes) = strip_rtp_header(&payload) {
                                            let out = ldac_dec.decode_a2dp_payload(media_bytes);
                                            synced_now = !out.0.is_empty();
                                            out
                                        } else {
                                            synced_now = false;
                                            (Vec::new(), avdtp.sample_rate)
                                        }
                                    }
                                };
                                last_synced_flag = synced_now;
                                let pkt_peak = pcm.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
                                if pkt_peak > win_peak {
                                    win_peak = pkt_peak;
                                }
                                if media_pkt_count == 1
                                    || media_pkt_count == 10
                                    || media_pkt_count == 50
                                    || media_pkt_count % 500 == 0
                                {
                                    logger.line(&format!(
                                        "Media pkt #{media_pkt_count}: codec={} raw={} [{}] samples={} sr={} peak={pkt_peak:.4}{diag_note}",
                                        avdtp.active_codec.label(),
                                        payload.len(),
                                        fmt_hex_prefix(&payload, 16),
                                        pcm.len(),
                                        out_rate
                                    ));
                                }
                                audio_out.send_samples(pcm, out_rate);
                            }
                            ChannelKind::Avctp => {
                                let step = avrcp.handle_avctp_pdu(&payload);
                                logger.line(&format!(
                                    "AVRCP in [{}] -> out={} meta={} vol={:?}",
                                    fmt_hex_prefix(&payload, 14),
                                    step.outbound.len(),
                                    step.metadata_updated,
                                    step.set_local_volume
                                ));
                                for out_pdu in &step.outbound {
                                    send_to_avctp(&transport, &l2cap, h, out_pdu);
                                }
                                if step.metadata_updated {
                                    logger.line(&format!(
                                        "AVRCP meta: title='{}' artist='{}' art_handle='{}'",
                                        avrcp.meta.title,
                                        avrcp.meta.artist,
                                        avrcp.meta.cover_art_handle
                                    ));
                                    if avrcp.meta.cover_art_handle != last_art_handle {
                                        last_art_handle = avrcp.meta.cover_art_handle.clone();
                                        current_art_bytes = None;
                                        if !last_art_handle.is_empty() {
                                            logger.line(&format!(
                                                "AVRCP cover art handle={last_art_handle}"
                                            ));
                                            for f in bip_client.queue_handle(&last_art_handle) {
                                                let _ = transport.send_acl_data(h, &f);
                                            }
                                            if let Some(psm) = bip_psm {
                                                if !bip_connect_started {
                                                    bip_connect_started = true;
                                                    let (_, req) = l2cap.build_connect_req(
                                                        psm,
                                                        ChannelKind::BipObex,
                                                    );
                                                    let _ = transport.send_acl_data(h, &req);
                                                }
                                            }
                                        }
                                    }
                                    let playing = avrcp.meta.playing || avdtp.streaming;
                                    publish_avrcp_meta(
                                        media_tx,
                                        &avrcp,
                                        playing,
                                        current_art_bytes.clone(),
                                    );
                                }
                                if let Some(vol) = step.set_local_volume {
                                    let _ = volume_sync::set_system_volume_avrcp(vol);
                                    last_remote_vol_applied = Instant::now();
                                    last_synced_vol = vol;
                                    let mut g = state.lock().unwrap();
                                    g.dongle.synced_volume_pct =
                                        Some(volume_sync::avrcp_to_percent(vol));
                                    drop(g);
                                    notify_ui(state);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        stop_flag.store(true, Ordering::Relaxed);
        hci_q.cancel_all();
        acl_q.cancel_all();
    });

    clear_avrcp_meta(media_tx);
    mark_peer_disconnected(state, active_dev_id.as_deref());
    notify_ui(state);
    next_cmd
}

enum CmdOutcome {
    Continue,
    ExitSession(Option<WinUsbCommand>),
}

fn handle_session_cmd(
    cmd: WinUsbCommand,
    transport: &UsbBtTransport,
    l2cap: &L2capMux,
    acl_handle: Option<u16>,
    passthrough_txn: &mut u8,
    avrcp: &mut AvrcpEngine,
    state: &AppStateHandle,
) -> CmdOutcome {
    match cmd {
        WinUsbCommand::DisconnectAll => {
            if let Some(h) = acl_handle {
                let mut p = Vec::with_capacity(3);
                p.extend_from_slice(&h.to_le_bytes());
                p.push(0x13); // Remote User Terminated
                let _ = transport.send_hci_command(hci::HCI_DISCONNECT, &p);
            }
            let mut g = state.lock().unwrap();
            g.status_banner = String::from("WinUSB disconnected");
            CmdOutcome::ExitSession(None)
        }
        c @ (WinUsbCommand::Connect { .. } | WinUsbCommand::Listen { .. }) => {
            if let Some(h) = acl_handle {
                let mut p = Vec::with_capacity(3);
                p.extend_from_slice(&h.to_le_bytes());
                p.push(0x13);
                let _ = transport.send_hci_command(hci::HCI_DISCONNECT, &p);
            }
            CmdOutcome::ExitSession(Some(c))
        }
        WinUsbCommand::SendAvrcpPassThrough(op_id) => {
            if let Some(h) = acl_handle {
                *passthrough_txn = passthrough_txn.wrapping_add(2) & 0x0F;
                for p in build_passthrough_pair(*passthrough_txn, op_id) {
                    send_to_avctp(transport, l2cap, h, &p);
                }
            }
            CmdOutcome::Continue
        }
        WinUsbCommand::SetVolumeSync(enabled) => {
            avrcp.sync_volume = enabled;
            let mut g = state.lock().unwrap();
            g.dongle.synced_volume_pct = if enabled {
                volume_sync::get_system_volume_avrcp().map(volume_sync::avrcp_to_percent)
            } else {
                None
            };
            drop(g);
            notify_ui(state);
            CmdOutcome::Continue
        }
        WinUsbCommand::RescanDongle
        | WinUsbCommand::RestartAudio
        | WinUsbCommand::SetPreferredCodec(_) => CmdOutcome::Continue,
    }
}
