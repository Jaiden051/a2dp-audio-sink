use std::collections::HashMap;

pub const PSM_SDP: u16 = 0x0001;
pub const PSM_AVCTP: u16 = 0x0017;
pub const PSM_AVDTP: u16 = 0x0019;

pub const CID_SIGNALING: u16 = 0x0001;

// L2CAP signaling codes
const L2CAP_CONN_REQ: u8 = 0x02;
const L2CAP_CONN_RSP: u8 = 0x03;
const L2CAP_CONF_REQ: u8 = 0x04;
const L2CAP_CONF_RSP: u8 = 0x05;
const L2CAP_DISCONN_REQ: u8 = 0x06;
const L2CAP_DISCONN_RSP: u8 = 0x07;
const L2CAP_ECHO_REQ: u8 = 0x08;
const L2CAP_ECHO_RSP: u8 = 0x09;
const L2CAP_INFO_REQ: u8 = 0x0A;
const L2CAP_INFO_RSP: u8 = 0x0B;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelKind {
    Sdp,
    SdpClient,
    AvdtpSignal,
    AvdtpMedia,
    Avctp,
    BipObex,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct L2capChannel {
    pub local_cid: u16,
    pub remote_cid: u16,
    pub psm: u16,
    pub kind: ChannelKind,
    pub conf_sent: bool,
    pub configured_local: bool,
    pub configured_remote: bool,
    pub use_fcs: bool,
    pub rfc_retried: bool,
}

impl L2capChannel {
    pub fn is_ready(&self) -> bool {
        self.remote_cid != 0 && self.configured_local && self.configured_remote
    }
}

pub struct L2capMux {
    next_local_cid: u16,
    next_sig_id: u8,
    pub channels: HashMap<u16, L2capChannel>,
}

impl Default for L2capMux {
    fn default() -> Self {
        Self::new()
    }
}

impl L2capMux {
    pub fn new() -> Self {
        Self {
            next_local_cid: 0x0040,
            next_sig_id: 1,
            channels: HashMap::new(),
        }
    }

    pub fn alloc_cid(&mut self) -> u16 {
        let c = self.next_local_cid;
        self.next_local_cid = self.next_local_cid.wrapping_add(1).max(0x0040);
        c
    }

    pub fn next_id(&mut self) -> u8 {
        let id = self.next_sig_id;
        self.next_sig_id = self.next_sig_id.wrapping_add(1).max(1);
        id
    }

    pub fn wrap_pdu(remote_cid: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + payload.len());
        out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        out.extend_from_slice(&remote_cid.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    pub fn is_channel_ready(&self, kind: ChannelKind) -> bool {
        self.channels
            .values()
            .any(|c| c.kind == kind && c.is_ready())
    }

    pub fn build_connect_req(&mut self, psm: u16, kind: ChannelKind) -> (u16, Vec<u8>) {
        let local_cid = self.alloc_cid();
        let id = self.next_id();
        self.channels.insert(
            local_cid,
            L2capChannel {
                local_cid,
                remote_cid: 0,
                psm,
                kind,
                conf_sent: false,
                configured_local: false,
                configured_remote: false,
                use_fcs: true,
                rfc_retried: false,
            },
        );
        let mut sig = Vec::with_capacity(8);
        sig.push(L2CAP_CONN_REQ);
        sig.push(id);
        sig.extend_from_slice(&4u16.to_le_bytes());
        sig.extend_from_slice(&psm.to_le_bytes());
        sig.extend_from_slice(&local_cid.to_le_bytes());
        (local_cid, Self::wrap_pdu(CID_SIGNALING, &sig))
    }

    pub fn build_disconn_req(&mut self, local_cid: u16) -> Option<Vec<u8>> {
        let ch = self.channels.remove(&local_cid)?;
        if ch.remote_cid == 0 {
            return None;
        }
        let id = self.next_id();
        let mut sig = vec![L2CAP_DISCONN_REQ, id, 4, 0];
        sig.extend_from_slice(&ch.remote_cid.to_le_bytes());
        sig.extend_from_slice(&ch.local_cid.to_le_bytes());
        Some(Self::wrap_pdu(CID_SIGNALING, &sig))
    }

    fn build_conf_req_for_channel(&mut self, dcid: u16, kind: ChannelKind, rfc_override: Option<&[u8]>) -> Vec<u8> {
        let cid = self.next_id();
        let mut opts = vec![0x01, 0x02, 0x00, 0x04]; // MTU = 1024
        if kind == ChannelKind::BipObex {
            if let Some(rfc) = rfc_override {
                opts.extend_from_slice(rfc);
            } else {
                // RFC Mode=0x03 (ERTM), TxWin=16, MaxTx=10, RetransTo=2000ms, MonTo=12000ms, MaxPDU=1008
                opts.extend_from_slice(&[
                    0x04, 0x09, 0x03, 16, 10, 0xD0, 0x07, 0xE0, 0x2E, 0xF0, 0x03,
                ]);
            }
        }
        let mut cfg = vec![L2CAP_CONF_REQ, cid];
        cfg.extend_from_slice(&((4 + opts.len()) as u16).to_le_bytes());
        cfg.extend_from_slice(&dcid.to_le_bytes());
        cfg.extend_from_slice(&0u16.to_le_bytes());
        cfg.extend_from_slice(&opts);
        Self::wrap_pdu(CID_SIGNALING, &cfg)
    }

    /// Handles an incoming L2CAP signaling command and returns optional outbound L2CAP PDUs.
    pub fn handle_signaling(&mut self, payload: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos + 4 <= payload.len() {
            let code = payload[pos];
            let id = payload[pos + 1];
            let len = u16::from_le_bytes([payload[pos + 2], payload[pos + 3]]) as usize;
            pos += 4;
            if pos + len > payload.len() {
                break;
            }
            let body = &payload[pos..pos + len];
            pos += len;

            match code {
                L2CAP_CONN_REQ if body.len() >= 4 => {
                    let psm = u16::from_le_bytes([body[0], body[1]]);
                    let scid = u16::from_le_bytes([body[2], body[3]]);
                    let dcid = self.alloc_cid();
                    let kind = match psm {
                        PSM_SDP => ChannelKind::Sdp,
                        PSM_AVCTP => ChannelKind::Avctp,
                        PSM_AVDTP => {
                            let has_sig = self
                                .channels
                                .values()
                                .any(|c| c.kind == ChannelKind::AvdtpSignal);
                            if has_sig {
                                ChannelKind::AvdtpMedia
                            } else {
                                ChannelKind::AvdtpSignal
                            }
                        }
                        _ => ChannelKind::Sdp,
                    };
                    self.channels.insert(
                        dcid,
                        L2capChannel {
                            local_cid: dcid,
                            remote_cid: scid,
                            psm,
                            kind,
                            conf_sent: true,
                            configured_local: false,
                            configured_remote: false,
                            use_fcs: true,
                            rfc_retried: false,
                        },
                    );
                    let mut rsp = vec![L2CAP_CONN_RSP, id, 8, 0];
                    rsp.extend_from_slice(&dcid.to_le_bytes());
                    rsp.extend_from_slice(&scid.to_le_bytes());
                    rsp.extend_from_slice(&0u16.to_le_bytes()); // Success
                    rsp.extend_from_slice(&0u16.to_le_bytes());
                    out.push(Self::wrap_pdu(CID_SIGNALING, &rsp));

                    // Send our ConfigReq with MTU 1024
                    out.push(self.build_conf_req_for_channel(scid, kind, None));
                }
                L2CAP_CONN_RSP if body.len() >= 8 => {
                    let dcid = u16::from_le_bytes([body[0], body[1]]);
                    let scid = u16::from_le_bytes([body[2], body[3]]);
                    let result = u16::from_le_bytes([body[4], body[5]]);
                    if result == 0x0001 {
                        // Pending: record remote CID if supplied, keep waiting
                        if let Some(ch) = self.channels.get_mut(&scid) {
                            if dcid != 0 {
                                ch.remote_cid = dcid;
                            }
                        }
                    } else if result == 0x0000 {
                        let send_kind = if let Some(ch) = self.channels.get_mut(&scid) {
                            ch.remote_cid = dcid;
                            if !ch.conf_sent {
                                ch.conf_sent = true;
                                Some(ch.kind)
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if let Some(kind) = send_kind {
                            out.push(self.build_conf_req_for_channel(dcid, kind, None));
                        }
                    }
                }
                L2CAP_CONF_REQ if body.len() >= 4 => {
                    let dcid = u16::from_le_bytes([body[0], body[1]]);
                    let opts = &body[4..];
                    let mut echo_rfc: Vec<u8> = Vec::new();
                    let mut fcs_zero = false;
                    let mut op = 0usize;
                    while op + 2 <= opts.len() {
                        let otype = opts[op] & 0x7F;
                        let olen = opts[op + 1] as usize;
                        if op + 2 + olen > opts.len() {
                            break;
                        }
                        let oval = &opts[op + 2..op + 2 + olen];
                        if otype == 0x04 && olen == 9 {
                            echo_rfc.clear();
                            echo_rfc.extend_from_slice(&opts[op..op + 2 + olen]);
                        } else if otype == 0x05 && olen == 1 && oval[0] == 0x00 {
                            fcs_zero = true;
                        }
                        op += 2 + olen;
                    }
                    let scid = if let Some(ch) = self.channels.get_mut(&dcid) {
                        ch.configured_remote = true;
                        ch.use_fcs = !fcs_zero;
                        ch.remote_cid
                    } else {
                        0
                    };
                    let mut rsp = vec![L2CAP_CONF_RSP, id];
                    rsp.extend_from_slice(&((6 + echo_rfc.len()) as u16).to_le_bytes());
                    rsp.extend_from_slice(&scid.to_le_bytes());
                    rsp.extend_from_slice(&0u16.to_le_bytes()); // flags
                    rsp.extend_from_slice(&0u16.to_le_bytes()); // result = Success
                    rsp.extend_from_slice(&echo_rfc);
                    out.push(Self::wrap_pdu(CID_SIGNALING, &rsp));
                }
                L2CAP_CONF_RSP if body.len() >= 6 => {
                    let scid = u16::from_le_bytes([body[0], body[1]]);
                    let result = u16::from_le_bytes([body[4], body[5]]);
                    if result == 0 {
                        if let Some(ch) = self.channels.get_mut(&scid) {
                            ch.configured_local = true;
                        }
                    } else if result == 0x0001 && body.len() > 6 {
                        // Unacceptable Parameters: retry once adopting peer's suggested RFC option
                        let opts = &body[6..];
                        let mut peer_rfc: Option<Vec<u8>> = None;
                        let mut op = 0usize;
                        while op + 2 <= opts.len() {
                            let otype = opts[op] & 0x7F;
                            let olen = opts[op + 1] as usize;
                            if op + 2 + olen > opts.len() {
                                break;
                            }
                            if otype == 0x04 && olen == 9 {
                                peer_rfc = Some(opts[op..op + 2 + olen].to_vec());
                            }
                            op += 2 + olen;
                        }
                        let retry_info = self.channels.get_mut(&scid).and_then(|ch| {
                            if !ch.rfc_retried && ch.remote_cid != 0 {
                                ch.rfc_retried = true;
                                Some((ch.remote_cid, ch.kind))
                            } else {
                                None
                            }
                        });
                        if let (Some((rcid, kind)), Some(rfc)) = (retry_info, peer_rfc) {
                            out.push(self.build_conf_req_for_channel(rcid, kind, Some(&rfc)));
                        }
                    }
                }
                L2CAP_DISCONN_REQ if body.len() >= 4 => {
                    let dcid = u16::from_le_bytes([body[0], body[1]]);
                    let scid = u16::from_le_bytes([body[2], body[3]]);
                    self.channels.remove(&dcid);
                    let mut rsp = vec![L2CAP_DISCONN_RSP, id, 4, 0];
                    rsp.extend_from_slice(&dcid.to_le_bytes());
                    rsp.extend_from_slice(&scid.to_le_bytes());
                    out.push(Self::wrap_pdu(CID_SIGNALING, &rsp));
                }
                L2CAP_ECHO_REQ => {
                    let mut rsp = Vec::with_capacity(4 + body.len());
                    rsp.push(L2CAP_ECHO_RSP);
                    rsp.push(id);
                    rsp.extend_from_slice(&(body.len() as u16).to_le_bytes());
                    rsp.extend_from_slice(body);
                    out.push(Self::wrap_pdu(CID_SIGNALING, &rsp));
                }
                L2CAP_INFO_REQ if body.len() >= 2 => {
                    let info_type = u16::from_le_bytes([body[0], body[1]]);
                    let mut rsp = vec![L2CAP_INFO_RSP, id];
                    if info_type == 0x0002 {
                        // Extended features mask: ERTM (bit 3) | FCS Option (bit 5) = 0x0028
                        rsp.extend_from_slice(&8u16.to_le_bytes());
                        rsp.extend_from_slice(&info_type.to_le_bytes());
                        rsp.extend_from_slice(&0u16.to_le_bytes());
                        rsp.extend_from_slice(&0x0000_0028u32.to_le_bytes());
                    } else if info_type == 0x0003 {
                        // Fixed Channels Supported (8-byte mask: L2CAP Signaling Channel 0x0001 -> bit 1 = 0x02)
                        rsp.extend_from_slice(&12u16.to_le_bytes());
                        rsp.extend_from_slice(&info_type.to_le_bytes());
                        rsp.extend_from_slice(&0u16.to_le_bytes());
                        rsp.extend_from_slice(&[0x02, 0, 0, 0, 0, 0, 0, 0]);
                    } else {
                        rsp.extend_from_slice(&4u16.to_le_bytes());
                        rsp.extend_from_slice(&info_type.to_le_bytes());
                        rsp.extend_from_slice(&1u16.to_le_bytes()); // Not supported
                    }
                    out.push(Self::wrap_pdu(CID_SIGNALING, &rsp));
                }
                _ => {}
            }
        }
        out
    }
}

/// Reassembles HCI ACL IN packets (which may be fragmented across multiple USB bulk IN transfers
/// via PB=0x02 Start and PB=0x01 Continuation) into complete L2CAP PDUs `(handle, cid, payload)`.
#[derive(Debug, Default)]
pub struct AclReassembler {
    in_flight: HashMap<u16, (u16, usize, Vec<u8>)>,
}

impl AclReassembler {
    pub fn push_hci_acl_packet(&mut self, pkt: &[u8]) -> Option<(u16, u16, Vec<u8>)> {
        if pkt.len() < 4 {
            return None;
        }
        let handle_flags = u16::from_le_bytes([pkt[0], pkt[1]]);
        let handle = handle_flags & 0x0FFF;
        let pb = (handle_flags >> 12) & 0x03;
        let acl_len = u16::from_le_bytes([pkt[2], pkt[3]]) as usize;
        let frag_end = (4 + acl_len).min(pkt.len());
        let frag = &pkt[4..frag_end];

        match pb {
            // Start of L2CAP PDU (PB = 0b10 / 0b00)
            0x02 | 0x00 => {
                if frag.len() < 4 {
                    return None;
                }
                let l2_len = u16::from_le_bytes([frag[0], frag[1]]) as usize;
                let cid = u16::from_le_bytes([frag[2], frag[3]]);
                let data = &frag[4..];
                if data.len() >= l2_len {
                    self.in_flight.remove(&handle);
                    return Some((handle, cid, data[..l2_len].to_vec()));
                }
                let mut buf = Vec::with_capacity(l2_len);
                buf.extend_from_slice(data);
                self.in_flight.insert(handle, (cid, l2_len, buf));
                None
            }
            // Continuation fragment (PB = 0b01)
            0x01 => {
                let complete = if let Some((_cid, expected_len, buf)) = self.in_flight.get_mut(&handle)
                {
                    let need = expected_len.saturating_sub(buf.len());
                    let take = need.min(frag.len());
                    buf.extend_from_slice(&frag[..take]);
                    buf.len() >= *expected_len
                } else {
                    false
                };
                if complete {
                    if let Some((cid, expected_len, mut buf)) = self.in_flight.remove(&handle) {
                        buf.truncate(expected_len);
                        return Some((handle, cid, buf));
                    }
                }
                None
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acl_reassembler_joins_start_and_continuation_fragments() {
        let mut r = AclReassembler::default();
        // L2CAP payload = [1..=10], cid = 0x0041
        let handle = 0x0012u16;
        let cid = 0x0041u16;

        // First fragment: 4B HCI header + 4B L2CAP header (len=10, cid=0x0041) + 4B data
        let mut f1 = Vec::new();
        f1.extend_from_slice(&(handle | (0x02 << 12)).to_le_bytes());
        f1.extend_from_slice(&8u16.to_le_bytes());
        f1.extend_from_slice(&10u16.to_le_bytes());
        f1.extend_from_slice(&cid.to_le_bytes());
        f1.extend_from_slice(&[1, 2, 3, 4]);
        assert!(r.push_hci_acl_packet(&f1).is_none());

        // Second fragment: 4B HCI header (PB=0x01) + 6B data
        let mut f2 = Vec::new();
        f2.extend_from_slice(&(handle | (0x01 << 12)).to_le_bytes());
        f2.extend_from_slice(&6u16.to_le_bytes());
        f2.extend_from_slice(&[5, 6, 7, 8, 9, 10]);
        let done = r.push_hci_acl_packet(&f2).expect("reassembled");
        assert_eq!(done.0, handle);
        assert_eq!(done.1, cid);
        assert_eq!(done.2, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    }

    #[test]
    fn l2cap_handles_pending_then_success_and_echo_and_fixed_channels() {
        let mut mux = L2capMux::new();
        let (scid, _req) = mux.build_connect_req(PSM_AVCTP, ChannelKind::Avctp);

        // Pending (0x0001) should NOT emit CONF_REQ yet
        let mut pending = vec![L2CAP_CONN_RSP, 1, 8, 0];
        pending.extend_from_slice(&0x0055u16.to_le_bytes()); // dcid
        pending.extend_from_slice(&scid.to_le_bytes());
        pending.extend_from_slice(&0x0001u16.to_le_bytes()); // pending
        pending.extend_from_slice(&0u16.to_le_bytes());
        assert!(mux.handle_signaling(&pending).is_empty());
        assert_eq!(mux.channels.get(&scid).unwrap().remote_cid, 0x0055);

        // Success (0x0000) should emit CONF_REQ once
        let mut succ = vec![L2CAP_CONN_RSP, 1, 8, 0];
        succ.extend_from_slice(&0x0055u16.to_le_bytes());
        succ.extend_from_slice(&scid.to_le_bytes());
        succ.extend_from_slice(&0x0000u16.to_le_bytes());
        succ.extend_from_slice(&0u16.to_le_bytes());
        let out = mux.handle_signaling(&succ);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0][4], L2CAP_CONF_REQ);

        // Duplicate Success should not emit another CONF_REQ
        assert!(mux.handle_signaling(&succ).is_empty());

        // Echo Request -> Echo Response
        let echo_req = [L2CAP_ECHO_REQ, 9, 3, 0, 0xAA, 0xBB, 0xCC];
        let echo_rsp = mux.handle_signaling(&echo_req);
        assert_eq!(echo_rsp.len(), 1);
        assert_eq!(&echo_rsp[0][4..], &[L2CAP_ECHO_RSP, 9, 3, 0, 0xAA, 0xBB, 0xCC]);

        // InfoReq(0x0003 Fixed Channels)
        let info_req = [L2CAP_INFO_REQ, 10, 2, 0, 0x03, 0x00];
        let info_rsp = mux.handle_signaling(&info_req);
        assert_eq!(info_rsp.len(), 1);
        assert_eq!(info_rsp[0][4], L2CAP_INFO_RSP);
        assert_eq!(info_rsp[0][12], 0x02);
    }
}
