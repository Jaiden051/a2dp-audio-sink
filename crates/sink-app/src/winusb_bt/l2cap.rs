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
const L2CAP_INFO_REQ: u8 = 0x0A;
const L2CAP_INFO_RSP: u8 = 0x0B;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelKind {
    Sdp,
    AvdtpSignal,
    AvdtpMedia,
    Avctp,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct L2capChannel {
    pub local_cid: u16,
    pub remote_cid: u16,
    pub psm: u16,
    pub kind: ChannelKind,
    pub configured_local: bool,
    pub configured_remote: bool,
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
                configured_local: false,
                configured_remote: false,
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
                            configured_local: false,
                            configured_remote: false,
                        },
                    );
                    let mut rsp = vec![L2CAP_CONN_RSP, id, 8, 0];
                    rsp.extend_from_slice(&dcid.to_le_bytes());
                    rsp.extend_from_slice(&scid.to_le_bytes());
                    rsp.extend_from_slice(&0u16.to_le_bytes()); // Success
                    rsp.extend_from_slice(&0u16.to_le_bytes());
                    out.push(Self::wrap_pdu(CID_SIGNALING, &rsp));

                    // Send our ConfigReq with MTU 1024
                    let cid = self.next_id();
                    let mut cfg = vec![L2CAP_CONF_REQ, cid, 8, 0];
                    cfg.extend_from_slice(&scid.to_le_bytes());
                    cfg.extend_from_slice(&0u16.to_le_bytes());
                    cfg.extend_from_slice(&[0x01, 0x02, 0x00, 0x04]); // MTU = 1024
                    out.push(Self::wrap_pdu(CID_SIGNALING, &cfg));
                }
                L2CAP_CONN_RSP if body.len() >= 8 => {
                    let dcid = u16::from_le_bytes([body[0], body[1]]);
                    let scid = u16::from_le_bytes([body[2], body[3]]);
                    let result = u16::from_le_bytes([body[4], body[5]]);
                    if result == 0 {
                        if let Some(ch) = self.channels.get_mut(&scid) {
                            ch.remote_cid = dcid;
                        }
                        let cid = self.next_id();
                        let mut cfg = vec![L2CAP_CONF_REQ, cid, 8, 0];
                        cfg.extend_from_slice(&dcid.to_le_bytes());
                        cfg.extend_from_slice(&0u16.to_le_bytes());
                        cfg.extend_from_slice(&[0x01, 0x02, 0x00, 0x04]);
                        out.push(Self::wrap_pdu(CID_SIGNALING, &cfg));
                    }
                }
                L2CAP_CONF_REQ if body.len() >= 4 => {
                    let dcid = u16::from_le_bytes([body[0], body[1]]);
                    let scid = if let Some(ch) = self.channels.get_mut(&dcid) {
                        ch.configured_remote = true;
                        ch.remote_cid
                    } else {
                        0
                    };
                    let mut rsp = vec![L2CAP_CONF_RSP, id, 6, 0];
                    rsp.extend_from_slice(&scid.to_le_bytes());
                    rsp.extend_from_slice(&0u16.to_le_bytes()); // flags
                    rsp.extend_from_slice(&0u16.to_le_bytes()); // result = Success
                    out.push(Self::wrap_pdu(CID_SIGNALING, &rsp));
                }
                L2CAP_CONF_RSP if body.len() >= 6 => {
                    let scid = u16::from_le_bytes([body[0], body[1]]);
                    let result = u16::from_le_bytes([body[4], body[5]]);
                    if result == 0 {
                        if let Some(ch) = self.channels.get_mut(&scid) {
                            ch.configured_local = true;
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
                L2CAP_INFO_REQ if body.len() >= 2 => {
                    let info_type = u16::from_le_bytes([body[0], body[1]]);
                    let mut rsp = vec![L2CAP_INFO_RSP, id];
                    if info_type == 0x0002 {
                        // Extended features mask
                        rsp.extend_from_slice(&8u16.to_le_bytes());
                        rsp.extend_from_slice(&info_type.to_le_bytes());
                        rsp.extend_from_slice(&0u16.to_le_bytes());
                        rsp.extend_from_slice(&0u32.to_le_bytes());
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
}
