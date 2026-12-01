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
use audio_out::WasapiPlayer;
use avdtp::{strip_rtp_header, AvdtpSession, NegotiatedCodec};
use avrcp::{build_get_element_attributes, build_passthrough_pair, parse_avrcp_response, AvrcpTrackMetadata};
use codecs::{aac::AacDecoder, aptx::AptxDecoder, sbc::SbcDecoder};
use dongle::{scan_winusb_dongle, UsbBtTransport};
use l2cap::{ChannelKind, L2capMux, CID_SIGNALING, PSM_AVCTP, PSM_AVDTP};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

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

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WinUsbCommand::Connect {
                device_id,
                mac_address,
                preferred_codec,
            } => {
                run_winusb_session(
                    &state,
                    &rx,
                    &media_tx,
                    &device_id,
                    &mac_address,
                    preferred_codec,
                );
                refresh_dongle_status(&state);
            }
            WinUsbCommand::DisconnectAll => {
                refresh_dongle_status(&state);
            }
            WinUsbCommand::SendAvrcpPassThrough(_) => {}
        }
    }
}

fn run_winusb_session(
    state: &AppStateHandle,
    rx: &Receiver<WinUsbCommand>,
    media_tx: &Sender<MediaCommand>,
    device_id: &str,
    mac_address: &str,
    preferred_codec: PreferredCodec,
) {
    let Some(bd_addr) = hci::parse_mac(mac_address) else {
        let mut g = state.lock().unwrap();
        g.status_banner = String::from("WinUSB: invalid device MAC address");
        notify_ui(state);
        return;
    };

    let transport = match UsbBtTransport::open_first() {
        Ok(t) => t,
        Err(e) => {
            let mut g = state.lock().unwrap();
            g.status_banner = e;
            if let Some(d) = g.devices.get_mut(device_id) {
                d.status = ConnectionStatus::Disconnected;
            }
            notify_ui(state);
            return;
        }
    };

    {
        let mut g = state.lock().unwrap();
        if let Some(d) = g.devices.get_mut(device_id) {
            d.status = ConnectionStatus::Connecting;
        }
        g.status_banner = format!("WinUSB: initializing dongle for {mac_address}...");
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
    let _ = transport.send_hci_command(
        hci::HCI_CREATE_CONNECTION,
        &hci::build_create_connection(bd_addr),
    );

    let player = WasapiPlayer::open_default().ok();
    let mut l2cap = L2capMux::new();
    let mut avdtp = AvdtpSession::new(preferred_codec);
    let mut sbc_dec = SbcDecoder::new();
    let mut aptx_dec = AptxDecoder::new(false);
    let mut aptx_hd_dec = AptxDecoder::new(true);
    let mut aac_dec = AacDecoder::new(44100);
    let mut meta = AvrcpTrackMetadata::default();

    let mut acl_handle: Option<u16> = None;
    let mut avctp_txn: u8 = 0;

    // Event + ACL polling loop until DisconnectAll or HCI disconnect
    loop {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                WinUsbCommand::DisconnectAll => {
                    if let Some(h) = acl_handle {
                        let mut p = Vec::with_capacity(3);
                        p.extend_from_slice(&h.to_le_bytes());
                        p.push(0x13); // Remote User Terminated
                        let _ = transport.send_hci_command(hci::HCI_DISCONNECT, &p);
                    }
                    let _ = media_tx.send(MediaCommand::UpdateDongleMetadata {
                        active: false,
                        title: String::new(),
                        artist: String::new(),
                        album: String::new(),
                        playing: false,
                    });
                    let mut g = state.lock().unwrap();
                    if let Some(d) = g.devices.get_mut(device_id) {
                        d.status = ConnectionStatus::Disconnected;
                    }
                    g.status_banner = String::from("WinUSB disconnected");
                    notify_ui(state);
                    return;
                }
                WinUsbCommand::SendAvrcpPassThrough(op_id) => {
                    if let Some(h) = acl_handle {
                        if let Some(ch) = l2cap.channels.values().find(|c| c.kind == ChannelKind::Avctp)
                        {
                            avctp_txn = avctp_txn.wrapping_add(1) & 0x0F;
                            for p in build_passthrough_pair(avctp_txn, op_id) {
                                let _ = transport.send_acl_data(h, &L2capMux::wrap_pdu(ch.remote_cid, &p));
                            }
                        }
                    }
                }
                WinUsbCommand::Connect { .. } => {}
            }
        }

        if let Ok(evt) = transport.poll_hci_event() {
            if evt.len() >= 2 {
                let code = evt[0];
                match code {
                    // Connection Complete (0x03)
                    0x03 if evt.len() >= 13 && evt[2] == 0x00 => {
                        let h = u16::from_le_bytes([evt[3], evt[4]]);
                        acl_handle = Some(h);
                        let (_, req1) = l2cap.build_connect_req(PSM_AVDTP, ChannelKind::AvdtpSignal);
                        let _ = transport.send_acl_data(h, &req1);
                        let (_, req2) = l2cap.build_connect_req(PSM_AVCTP, ChannelKind::Avctp);
                        let _ = transport.send_acl_data(h, &req2);

                        let mut g = state.lock().unwrap();
                        if let Some(d) = g.devices.get_mut(device_id) {
                            d.status = ConnectionStatus::Connected;
                            d.active_codec = format!("{} (WinUSB)", avdtp.active_codec.label());
                        }
                        g.status_banner = String::from("WinUSB A2DP connected");
                        notify_ui(state);
                    }
                    // Connection Request (0x04)
                    0x04 if evt.len() >= 12 => {
                        let mut p = evt[2..8].to_vec();
                        p.push(0x01); // Slave role
                        let _ = transport.send_hci_command(hci::HCI_ACCEPT_CONNECTION_REQ, &p);
                    }
                    // Disconnection Complete (0x05)
                    0x05 => {
                        break;
                    }
                    // Link Key Request (0x17) -> Neg reply unless saved
                    0x17 if evt.len() >= 8 => {
                        let _ = transport.send_hci_command(hci::HCI_LINK_KEY_REQUEST_NEG_REPLY, &evt[2..8]);
                    }
                    // IO Capability Request (0x31) -> NoInputNoOutput (0x03), Just Works
                    0x31 if evt.len() >= 8 => {
                        let mut p = evt[2..8].to_vec();
                        p.extend_from_slice(&[0x03, 0x00, 0x00]);
                        let _ = transport.send_hci_command(hci::HCI_IO_CAPABILITY_REQUEST_REPLY, &p);
                    }
                    // User Confirmation Request (0x33) -> Accept
                    0x33 if evt.len() >= 8 => {
                        let _ = transport.send_hci_command(hci::HCI_USER_CONFIRMATION_REQUEST_REPLY, &evt[2..8]);
                    }
                    _ => {}
                }
            }
        }

        if let (Some(h), Ok(acl)) = (acl_handle, transport.poll_acl_in()) {
            if acl.len() >= 8 {
                let l2_len = u16::from_le_bytes([acl[4], acl[5]]) as usize;
                let cid = u16::from_le_bytes([acl[6], acl[7]]);
                let end = (8 + l2_len).min(acl.len());
                let payload = &acl[8..end];

                if cid == CID_SIGNALING {
                    for rsp in l2cap.handle_signaling(payload) {
                        let _ = transport.send_acl_data(h, &rsp);
                    }
                } else if let Some(ch) = l2cap.channels.get(&cid).cloned() {
                    match ch.kind {
                        ChannelKind::Sdp => {
                            if let Some(rsp) = sdp::handle_sdp_request(payload) {
                                let _ = transport.send_acl_data(
                                    h,
                                    &L2capMux::wrap_pdu(ch.remote_cid, &rsp),
                                );
                            }
                        }
                        ChannelKind::AvdtpSignal => {
                            if let Some(rsp) = avdtp.handle_signaling(payload) {
                                let _ = transport.send_acl_data(
                                    h,
                                    &L2capMux::wrap_pdu(ch.remote_cid, &rsp),
                                );
                                let mut g = state.lock().unwrap();
                                g.dongle.active_codec = avdtp.active_codec.label().to_string();
                                if let Some(d) = g.devices.get_mut(device_id) {
                                    d.active_codec = format!("{} (WinUSB)", avdtp.active_codec.label());
                                }
                                drop(g);
                                notify_ui(state);

                                if avdtp.streaming {
                                    if let Some(avctp) =
                                        l2cap.channels.values().find(|c| c.kind == ChannelKind::Avctp)
                                    {
                                        avctp_txn = avctp_txn.wrapping_add(1) & 0x0F;
                                        let req = build_get_element_attributes(avctp_txn);
                                        let _ = transport.send_acl_data(
                                            h,
                                            &L2capMux::wrap_pdu(avctp.remote_cid, &req),
                                        );
                                    }
                                }
                            }
                        }
                        ChannelKind::AvdtpMedia => {
                            if let (Some(media_bytes), Some(ref p)) =
                                (strip_rtp_header(payload), &player)
                            {
                                match avdtp.active_codec {
                                    NegotiatedCodec::Sbc => {
                                        if let Ok((pcm, sr)) = sbc_dec.decode_a2dp_payload(media_bytes)
                                        {
                                            p.write_interleaved_stereo(&pcm, sr);
                                        }
                                    }
                                    NegotiatedCodec::Aptx => {
                                        let pcm = aptx_dec.decode_payload(media_bytes);
                                        p.write_interleaved_stereo(&pcm, avdtp.sample_rate);
                                    }
                                    NegotiatedCodec::AptxHd => {
                                        let pcm = aptx_hd_dec.decode_payload(media_bytes);
                                        p.write_interleaved_stereo(&pcm, avdtp.sample_rate);
                                    }
                                    NegotiatedCodec::Aac => {
                                        if let Ok((pcm, sr)) = aac_dec.decode_latm_payload(media_bytes)
                                        {
                                            p.write_interleaved_stereo(&pcm, sr);
                                        }
                                    }
                                }
                            }
                        }
                        ChannelKind::Avctp => {
                            if parse_avrcp_response(payload, &mut meta) {
                                let _ = media_tx.send(MediaCommand::UpdateDongleMetadata {
                                    active: true,
                                    title: meta.title.clone(),
                                    artist: meta.artist.clone(),
                                    album: meta.album.clone(),
                                    playing: avdtp.streaming,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let _ = media_tx.send(MediaCommand::UpdateDongleMetadata {
        active: false,
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        playing: false,
    });
    let mut g = state.lock().unwrap();
    if let Some(d) = g.devices.get_mut(device_id) {
        d.status = ConnectionStatus::Disconnected;
    }
    notify_ui(state);
}
