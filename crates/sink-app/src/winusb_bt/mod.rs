pub mod audio_out;
pub mod avdtp;
pub mod avrcp;
pub mod codecs;
pub mod dongle;
pub mod hci;
pub mod l2cap;
pub mod sdp;

use crate::config::PreferredCodec;
use crate::events::{notify_ui, AppStateHandle, ConnectionStatus, MediaCommand, WinUsbCommand};
use crate::volume_sync;
use audio_out::WasapiPlayer;
use avdtp::{strip_rtp_header, AvdtpSession, NegotiatedCodec};
use avrcp::{build_passthrough_pair, AvrcpEngine};
use codecs::{aac::AacDecoder, aptx::AptxDecoder, sbc::SbcDecoder};
use dongle::{scan_winusb_dongle, UsbBtTransport};
use futures_lite::future::{block_on, or};
use l2cap::{AclReassembler, ChannelKind, L2capMux, CID_SIGNALING, PSM_AVCTP, PSM_AVDTP};
use nusb::transfer::RequestBuffer;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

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
    refresh_dongle_status(&state);
    let rx = Arc::new(Mutex::new(rx));

    loop {
        let cmd = match rx.lock().unwrap().recv() {
            Ok(c) => c,
            Err(_) => break,
        };
        match cmd {
            WinUsbCommand::Connect {
                device_id,
                mac_address,
                preferred_codec,
                sync_volume,
            } => {
                run_winusb_session(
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
                run_winusb_session(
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
            WinUsbCommand::SendAvrcpPassThrough(_) | WinUsbCommand::SetVolumeSync(_) => {}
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

fn publish_avrcp_meta(media_tx: &Sender<MediaCommand>, engine: &AvrcpEngine, playing: bool) {
    let _ = media_tx.send(MediaCommand::UpdateDongleMetadata {
        active: true,
        title: engine.meta.title.clone(),
        artist: engine.meta.artist.clone(),
        album: engine.meta.album.clone(),
        playing,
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

fn run_winusb_session(
    state: &AppStateHandle,
    rx: &Arc<Mutex<Receiver<WinUsbCommand>>>,
    media_tx: &Sender<MediaCommand>,
    target: Option<(String, String)>,
    preferred_codec: PreferredCodec,
    sync_volume: bool,
) {
    let target_dev_id = target.as_ref().map(|(id, _)| id.clone());
    let target_bd_addr = if let Some((ref dev_id, ref mac)) = target {
        match hci::parse_mac(mac) {
            Some(addr) => Some(addr),
            None => {
                let mut g = state.lock().unwrap();
                g.status_banner = format!("WinUSB: invalid MAC address for {dev_id}");
                if let Some(d) = g.devices.get_mut(dev_id) {
                    d.status = ConnectionStatus::Disconnected;
                }
                notify_ui(state);
                return;
            }
        }
    } else {
        None
    };

    let transport = match UsbBtTransport::open_first() {
        Ok(t) => t,
        Err(e) => {
            let mut g = state.lock().unwrap();
            g.status_banner = e;
            if let Some(ref did) = target_dev_id {
                if let Some(d) = g.devices.get_mut(did) {
                    d.status = ConnectionStatus::Disconnected;
                }
            }
            notify_ui(state);
            return;
        }
    };

    {
        let mut g = state.lock().unwrap();
        if let Some(ref did) = target_dev_id {
            if let Some(d) = g.devices.get_mut(did) {
                d.status = ConnectionStatus::Connecting;
            }
            g.status_banner = format!(
                "WinUSB: connecting dongle to {}...",
                target.as_ref().map(|t| t.1.as_str()).unwrap_or("")
            );
        } else {
            g.status_banner =
                String::from("WinUSB: listening as 'A2DP Audio Sink' (pair from phone)");
        }
        g.dongle.synced_volume_pct = None;
    }
    notify_ui(state);

    // Basic HCI startup sequence
    let _ = transport.send_hci_command(hci::HCI_RESET, &[]);
    std::thread::sleep(Duration::from_millis(80));
    let _ = transport.send_hci_command(
        hci::HCI_SET_EVENT_MASK,
        &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xBF, 0x3D],
    );
    let _ = transport.send_hci_command(
        hci::HCI_WRITE_LOCAL_NAME,
        &hci::build_write_local_name("A2DP Audio Sink"),
    );
    let _ = transport.send_hci_command(
        hci::HCI_WRITE_CLASS_OF_DEVICE,
        &hci::build_write_cod_audio_sink(),
    );
    let _ = transport.send_hci_command(hci::HCI_WRITE_SIMPLE_PAIRING_MODE, &[0x01]);
    let _ = transport.send_hci_command(hci::HCI_WRITE_SCAN_ENABLE, &[0x03]); // Page + Inquiry scan
    if let Some(bd_addr) = target_bd_addr {
        let _ = transport.send_hci_command(
            hci::HCI_CREATE_CONNECTION,
            &hci::build_create_connection(bd_addr),
        );
    }

    let iface = transport.clone_interface();
    let evt_mps = transport.evt_max_pkt.max(8);
    let evt_buf_len = ((260 + evt_mps - 1) / evt_mps) * evt_mps;
    let acl_mps = transport.acl_in_max_pkt.max(16);
    let acl_buf_len = ((1024 + acl_mps - 1) / acl_mps) * acl_mps;

    let mut hci_q = iface.interrupt_in_queue(transport.evt_ep);
    hci_q.submit(RequestBuffer::new(evt_buf_len));
    hci_q.submit(RequestBuffer::new(evt_buf_len));

    let mut acl_q = iface.bulk_in_queue(transport.acl_in_ep);
    acl_q.submit(RequestBuffer::new(acl_buf_len));
    acl_q.submit(RequestBuffer::new(acl_buf_len));
    acl_q.submit(RequestBuffer::new(acl_buf_len));

    let cmd_q = Arc::new(AsyncWakeQueue::<SessionEvent>::new());
    let stop_flag = Arc::new(AtomicBool::new(false));

    let player = WasapiPlayer::open_default().ok();
    let mut l2cap = L2capMux::new();
    let mut reassembler = AclReassembler::default();
    let mut avdtp = AvdtpSession::new(preferred_codec);
    let mut sbc_dec = SbcDecoder::new();
    let mut aptx_dec = AptxDecoder::new(false);
    let mut aptx_hd_dec = AptxDecoder::new(true);
    let mut aac_dec = AacDecoder::new(44100);
    let init_vol = volume_sync::get_system_volume_avrcp().unwrap_or(64);
    let mut avrcp = AvrcpEngine::new(sync_volume, init_vol);

    let mut acl_handle: Option<u16> = None;
    let mut active_peer_mac = target.as_ref().map(|(_, m)| m.clone()).unwrap_or_default();
    let mut avctp_initialized = false;
    let mut last_synced_vol = init_vol;
    let mut last_remote_vol_applied = Instant::now() - Duration::from_secs(2);
    let mut passthrough_txn: u8 = 0;
    let mut last_streaming = false;

    std::thread::scope(|scope| {
        let stop_tick = stop_flag.clone();
        let q_tick = cmd_q.clone();
        let rx_tick = rx.clone();
        let _ = std::thread::Builder::new()
            .name("winusb-cmd-tick".into())
            .spawn_scoped(scope, move || {
                let mut last_tick = Instant::now();
                while !stop_tick.load(Ordering::Relaxed) {
                    let res = rx_tick.lock().unwrap().recv_timeout(Duration::from_millis(40));
                    match res {
                        Ok(c) => q_tick.push(SessionEvent::Cmd(c)),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    if last_tick.elapsed() >= Duration::from_millis(150) {
                        last_tick = Instant::now();
                        q_tick.push(SessionEvent::Tick);
                    }
                }
            });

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
                    if handle_session_cmd(
                        c,
                        &transport,
                        &l2cap,
                        acl_handle,
                        &mut passthrough_txn,
                        &mut avrcp,
                        state,
                    ) {
                        break 'session;
                    }
                }
                SessionEvent::Error(err) => {
                    let mut g = state.lock().unwrap();
                    g.status_banner = format!("WinUSB stopped: {err}");
                    notify_ui(state);
                    break 'session;
                }
                SessionEvent::Tick => {
                    if !avctp_initialized && l2cap.is_channel_ready(ChannelKind::Avctp) {
                        if let Some(h) = acl_handle {
                            avctp_initialized = true;
                            let cur_vol = volume_sync::get_system_volume_avrcp().unwrap_or(64);
                            avrcp.local_vol_7bit = cur_vol;
                            last_synced_vol = cur_vol;
                            for req in avrcp.initial_ct_requests() {
                                send_to_avctp(&transport, &l2cap, h, &req);
                            }
                            publish_avrcp_meta(media_tx, &avrcp, avdtp.streaming);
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
                            if status == 0x00 {
                                acl_handle = Some(h);
                                active_peer_mac = peer_mac.clone();
                                if target_bd_addr.is_some() {
                                    let (_, req1) = l2cap
                                        .build_connect_req(PSM_AVDTP, ChannelKind::AvdtpSignal);
                                    let _ = transport.send_acl_data(h, &req1);
                                    let (_, req2) =
                                        l2cap.build_connect_req(PSM_AVCTP, ChannelKind::Avctp);
                                    let _ = transport.send_acl_data(h, &req2);
                                }
                                let mut g = state.lock().unwrap();
                                if let Some(ref did) = target_dev_id {
                                    if let Some(d) = g.devices.get_mut(did) {
                                        d.status = ConnectionStatus::Connected;
                                        d.active_codec =
                                            format!("{} (WinUSB)", avdtp.active_codec.label());
                                    }
                                }
                                g.status_banner = format!("WinUSB connected ({peer_mac})");
                                drop(g);
                                notify_ui(state);
                            } else {
                                let mut g = state.lock().unwrap();
                                g.status_banner = String::from(
                                    "WinUSB: waiting for phone to connect/pair as 'A2DP Audio Sink'...",
                                );
                                drop(g);
                                notify_ui(state);
                            }
                        }
                        // Connection Request (0x04)
                        0x04 if evt.len() >= 12 => {
                            let mut p = evt[2..8].to_vec();
                            p.push(0x01); // Slave role
                            let _ = transport.send_hci_command(hci::HCI_ACCEPT_CONNECTION_REQ, &p);
                        }
                        // Disconnection Complete (0x05)
                        0x05 => {
                            break 'session;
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
                                let reply = hci::build_link_key_reply(&evt[2..8], &key);
                                let _ = transport
                                    .send_hci_command(hci::HCI_LINK_KEY_REQUEST_REPLY, &reply);
                            } else {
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
                                let hex = hci::encode_link_key_hex(&key);
                                let mut g = state.lock().unwrap();
                                g.config.winusb_link_keys.insert(peer_mac, hex);
                                let _ = g.config.save();
                            }
                        }
                        // IO Capability Request (0x31) -> NoInputNoOutput (Just Works)
                        0x31 if evt.len() >= 8 => {
                            let mut p = evt[2..8].to_vec();
                            p.extend_from_slice(&[0x03, 0x00, 0x00]);
                            let _ =
                                transport.send_hci_command(hci::HCI_IO_CAPABILITY_REQUEST_REPLY, &p);
                        }
                        // User Confirmation Request (0x33) -> Accept
                        0x33 if evt.len() >= 8 => {
                            let _ = transport.send_hci_command(
                                hci::HCI_USER_CONFIRMATION_REQUEST_REPLY,
                                &evt[2..8],
                            );
                        }
                        _ => {}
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
                        for rsp in l2cap.handle_signaling(&payload) {
                            let _ = transport.send_acl_data(h, &rsp);
                        }
                        if !avctp_initialized && l2cap.is_channel_ready(ChannelKind::Avctp) {
                            avctp_initialized = true;
                            let cur_vol = volume_sync::get_system_volume_avrcp().unwrap_or(64);
                            avrcp.local_vol_7bit = cur_vol;
                            last_synced_vol = cur_vol;
                            for req in avrcp.initial_ct_requests() {
                                send_to_avctp(&transport, &l2cap, h, &req);
                            }
                            publish_avrcp_meta(media_tx, &avrcp, avdtp.streaming);
                            if avrcp.sync_volume {
                                let mut g = state.lock().unwrap();
                                g.dongle.synced_volume_pct =
                                    Some(volume_sync::avrcp_to_percent(cur_vol));
                                drop(g);
                                notify_ui(state);
                            }
                        }
                    } else if let Some(ch) = l2cap.channels.get(&cid).cloned() {
                        match ch.kind {
                            ChannelKind::Sdp => {
                                if let Some(rsp) = sdp::handle_sdp_request(&payload) {
                                    let _ = transport.send_acl_data(
                                        h,
                                        &L2capMux::wrap_pdu(ch.remote_cid, &rsp),
                                    );
                                }
                            }
                            ChannelKind::AvdtpSignal => {
                                if let Some(rsp) = avdtp.handle_signaling(&payload) {
                                    let _ = transport.send_acl_data(
                                        h,
                                        &L2capMux::wrap_pdu(ch.remote_cid, &rsp),
                                    );
                                    let mut g = state.lock().unwrap();
                                    g.dongle.active_codec = avdtp.active_codec.label().to_string();
                                    if let Some(ref did) = target_dev_id {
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
                                        if avctp_initialized {
                                            publish_avrcp_meta(media_tx, &avrcp, avdtp.streaming);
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
                                if let Some(ref p) = player {
                                    match avdtp.active_codec {
                                        NegotiatedCodec::Aptx => {
                                            let pcm = aptx_dec.decode_payload(&payload);
                                            p.write_interleaved_stereo(&pcm, avdtp.sample_rate);
                                        }
                                        NegotiatedCodec::Sbc => {
                                            if let Some(media_bytes) = strip_rtp_header(&payload) {
                                                if let Ok((pcm, sr)) =
                                                    sbc_dec.decode_a2dp_payload(media_bytes)
                                                {
                                                    p.write_interleaved_stereo(&pcm, sr);
                                                }
                                            }
                                        }
                                        NegotiatedCodec::AptxHd => {
                                            if let Some(media_bytes) = strip_rtp_header(&payload) {
                                                let pcm = aptx_hd_dec.decode_payload(media_bytes);
                                                p.write_interleaved_stereo(&pcm, avdtp.sample_rate);
                                            }
                                        }
                                        NegotiatedCodec::Aac => {
                                            if let Some(media_bytes) = strip_rtp_header(&payload) {
                                                if let Ok((pcm, sr)) =
                                                    aac_dec.decode_latm_payload(media_bytes)
                                                {
                                                    p.write_interleaved_stereo(&pcm, sr);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            ChannelKind::Avctp => {
                                let step = avrcp.handle_avctp_pdu(&payload);
                                for out_pdu in &step.outbound {
                                    send_to_avctp(&transport, &l2cap, h, out_pdu);
                                }
                                if step.metadata_updated {
                                    let playing = avrcp.meta.playing || avdtp.streaming;
                                    publish_avrcp_meta(media_tx, &avrcp, playing);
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

    let _ = media_tx.send(MediaCommand::UpdateDongleMetadata {
        active: false,
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        playing: false,
    });
    let mut g = state.lock().unwrap();
    g.dongle.synced_volume_pct = None;
    if let Some(ref did) = target_dev_id {
        if let Some(d) = g.devices.get_mut(did) {
            d.status = ConnectionStatus::Disconnected;
            d.audio_signal_active = false;
        }
    }
    notify_ui(state);
}

fn handle_session_cmd(
    cmd: WinUsbCommand,
    transport: &UsbBtTransport,
    l2cap: &L2capMux,
    acl_handle: Option<u16>,
    passthrough_txn: &mut u8,
    avrcp: &mut AvrcpEngine,
    state: &AppStateHandle,
) -> bool {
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
            return true;
        }
        WinUsbCommand::SendAvrcpPassThrough(op_id) => {
            if let Some(h) = acl_handle {
                *passthrough_txn = passthrough_txn.wrapping_add(2) & 0x0F;
                for p in build_passthrough_pair(*passthrough_txn, op_id) {
                    send_to_avctp(transport, l2cap, h, &p);
                }
            }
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
        }
        WinUsbCommand::RescanDongle | WinUsbCommand::Connect { .. } | WinUsbCommand::Listen { .. } => {}
    }
    false
}
