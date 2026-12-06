/// Minimal AVRCP 1.6 Cover Art OBEX/BIP client over L2CAP Enhanced Retransmission Mode (ERTM).

use crate::winusb_bt::l2cap::L2capMux;

/// Bluetooth BIP-over-OBEX Target UUID for AVRCP Cover Art:
/// 7163DD54-4A7E-11E2-B47C-0050C2490048
pub const BIP_TARGET_UUID: [u8; 16] = [
    0x71, 0x63, 0xDD, 0x54, 0x4A, 0x7E, 0x11, 0xE2, 0xB4, 0x7C, 0x00, 0x50, 0xC2, 0x49, 0x00, 0x48,
];

const MAX_ART_BYTES: usize = 2 * 1024 * 1024;
const MAX_OBEX_PKT: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BipState {
    Idle,
    Connecting,
    Connected,
    FetchingThumb,
    FetchingImgFallback,
}

#[derive(Debug, Clone, Default)]
pub struct BipStepResult {
    pub outbound: Vec<Vec<u8>>,
    pub just_connected: bool,
    pub completed_art: Option<(String, Vec<u8>)>,
    pub log: Option<String>,
}

/// L2CAP ERTM 16-bit CRC (CRC-16/ARC, poly 0xA001, init 0x0000).
pub fn crc16_l2cap(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

pub struct BipCoverArtClient {
    pub state: BipState,
    pub remote_cid: u16,
    pub use_fcs: bool,
    tx_seq: u8,
    req_seq: u8,
    conn_id: Option<u32>,
    pending_handle: Option<String>,
    active_handle: Option<String>,
    sar_buf: Vec<u8>,
    sar_expected: usize,
    obex_rx_buf: Vec<u8>,
    art_buf: Vec<u8>,
}

impl Default for BipCoverArtClient {
    fn default() -> Self {
        Self::new()
    }
}

impl BipCoverArtClient {
    pub fn new() -> Self {
        Self {
            state: BipState::Idle,
            remote_cid: 0,
            use_fcs: true,
            tx_seq: 0,
            req_seq: 0,
            conn_id: None,
            pending_handle: None,
            active_handle: None,
            sar_buf: Vec::new(),
            sar_expected: 0,
            obex_rx_buf: Vec::new(),
            art_buf: Vec::new(),
        }
    }

    pub fn start_connect(&mut self, remote_cid: u16, use_fcs: bool) -> Vec<Vec<u8>> {
        self.remote_cid = remote_cid;
        self.use_fcs = use_fcs;
        self.state = BipState::Connecting;
        self.tx_seq = 0;
        self.req_seq = 0;
        self.conn_id = None;
        self.sar_buf.clear();
        self.sar_expected = 0;
        self.obex_rx_buf.clear();
        self.art_buf.clear();

        let connect_pkt = build_obex_connect();
        vec![self.wrap_iframe(&connect_pkt)]
    }

    pub fn queue_handle(&mut self, handle: &str) -> Vec<Vec<u8>> {
        let trimmed = handle.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        self.pending_handle = Some(trimmed.to_string());
        if self.state == BipState::Connected {
            self.begin_pending_get()
        } else {
            Vec::new()
        }
    }

    fn begin_pending_get(&mut self) -> Vec<Vec<u8>> {
        let Some(handle) = self.pending_handle.take() else {
            return Vec::new();
        };
        let Some(cid_obex) = self.conn_id else {
            return Vec::new();
        };
        self.active_handle = Some(handle.clone());
        self.art_buf.clear();
        self.obex_rx_buf.clear();
        self.state = BipState::FetchingThumb;
        let req = build_obex_get_image(cid_obex, &handle, false);
        vec![self.wrap_iframe(&req)]
    }

    fn wrap_iframe(&mut self, info: &[u8]) -> Vec<u8> {
        let tx = self.tx_seq & 0x3F;
        self.tx_seq = (self.tx_seq + 1) & 0x3F;
        let ctrl: u16 = ((tx as u16) << 1) | (((self.req_seq & 0x3F) as u16) << 8);
        self.wrap_ertm_frame(ctrl, info)
    }

    fn build_rr_sframe(&self) -> Vec<u8> {
        let ctrl: u16 = 0x0001 | (((self.req_seq & 0x3F) as u16) << 8);
        self.wrap_ertm_frame(ctrl, &[])
    }

    fn wrap_ertm_frame(&self, ctrl: u16, info: &[u8]) -> Vec<u8> {
        let l2_len = 2 + info.len() + if self.use_fcs { 2 } else { 0 };
        let mut pdu = Vec::with_capacity(4 + l2_len);
        pdu.extend_from_slice(&(l2_len as u16).to_le_bytes());
        pdu.extend_from_slice(&self.remote_cid.to_le_bytes());
        pdu.extend_from_slice(&ctrl.to_le_bytes());
        pdu.extend_from_slice(info);
        if self.use_fcs {
            let fcs = crc16_l2cap(&pdu);
            pdu.extend_from_slice(&fcs.to_le_bytes());
        }
        pdu
    }

    #[cfg(test)]
    pub fn wrap_raw_for_test(&self, ctrl: u16, info: &[u8]) -> Vec<u8> {
        // Test helper: return only L2CAP payload (without the 4-byte L2CAP header)
        let mut out = Vec::with_capacity(2 + info.len() + if self.use_fcs { 2 } else { 0 });
        out.extend_from_slice(&ctrl.to_le_bytes());
        out.extend_from_slice(info);
        if self.use_fcs {
            // In real packets FCS is over [len, cid, ctrl, info], which receiver strips by length.
            out.extend_from_slice(&0u16.to_le_bytes());
        }
        out
    }

    pub fn on_ertm_pdu(&mut self, pdu: &[u8]) -> BipStepResult {
        let mut res = BipStepResult::default();
        if pdu.len() < 2 {
            return res;
        }
        let body = if self.use_fcs {
            if pdu.len() < 4 {
                return res;
            }
            &pdu[..pdu.len() - 2]
        } else {
            pdu
        };
        let ctrl = u16::from_le_bytes([body[0], body[1]]);
        let info = &body[2..];

        // S-frame (bit 0 == 1)
        if (ctrl & 0x0001) != 0 {
            let poll = (ctrl & 0x0010) != 0;
            if poll && self.remote_cid != 0 {
                // Respond to Poll with RR S-frame (F=1)
                let rsp_ctrl = 0x0001 | 0x0080 | (((self.req_seq & 0x3F) as u16) << 8);
                res.outbound.push(self.wrap_ertm_frame(rsp_ctrl, &[]));
            }
            return res;
        }

        // I-frame (bit 0 == 0)
        let peer_tx = ((ctrl >> 1) & 0x3F) as u8;
        let sar = (ctrl >> 14) & 0x03;

        // Advance ReqSeq if in-order, and acknowledge with RR S-frame
        if peer_tx == self.req_seq {
            self.req_seq = (self.req_seq + 1) & 0x3F;
        }
        if self.remote_cid != 0 {
            res.outbound.push(self.build_rr_sframe());
        }

        let sdu_ready: Option<Vec<u8>> = match sar {
            // Unsegmented SDU
            0 => Some(info.to_vec()),
            // Start of segmented SDU
            1 if info.len() >= 2 => {
                self.sar_expected = u16::from_le_bytes([info[0], info[1]]) as usize;
                self.sar_buf.clear();
                self.sar_buf.extend_from_slice(&info[2..]);
                if self.sar_expected > MAX_OBEX_PKT {
                    self.sar_buf.clear();
                    self.sar_expected = 0;
                } else if self.sar_buf.len() >= self.sar_expected && self.sar_expected > 0 {
                    let mut full = std::mem::take(&mut self.sar_buf);
                    full.truncate(self.sar_expected);
                    self.sar_expected = 0;
                    return self.process_sdu(&full, res);
                }
                None
            }
            // Continuation
            3 => {
                if self.sar_buf.len() + info.len() <= MAX_OBEX_PKT {
                    self.sar_buf.extend_from_slice(info);
                }
                None
            }
            // End of segmented SDU
            2 => {
                if self.sar_buf.len() + info.len() <= MAX_OBEX_PKT {
                    self.sar_buf.extend_from_slice(info);
                }
                let mut full = std::mem::take(&mut self.sar_buf);
                if self.sar_expected > 0 && full.len() > self.sar_expected {
                    full.truncate(self.sar_expected);
                }
                self.sar_expected = 0;
                Some(full)
            }
            _ => None,
        };

        if let Some(sdu) = sdu_ready {
            return self.process_sdu(&sdu, res);
        }
        res
    }

    fn process_sdu(&mut self, sdu: &[u8], mut res: BipStepResult) -> BipStepResult {
        if self.obex_rx_buf.len() + sdu.len() > MAX_OBEX_PKT {
            self.obex_rx_buf.clear();
            return res;
        }
        self.obex_rx_buf.extend_from_slice(sdu);
        if self.obex_rx_buf.len() < 3 {
            return res;
        }
        let pkt_len = u16::from_be_bytes([self.obex_rx_buf[1], self.obex_rx_buf[2]]) as usize;
        if pkt_len < 3 || self.obex_rx_buf.len() < pkt_len {
            return res;
        }
        let pkt = self.obex_rx_buf[..pkt_len].to_vec();
        self.obex_rx_buf.drain(..pkt_len);
        self.handle_obex_response(&pkt, &mut res);
        res
    }

    fn handle_obex_response(&mut self, pkt: &[u8], res: &mut BipStepResult) {
        let code = pkt[0];
        match self.state {
            BipState::Connecting => {
                if code == 0xA0 && pkt.len() >= 7 {
                    let conn_id = parse_obex_connection_id(&pkt[7..]);
                    self.conn_id = conn_id;
                    self.state = BipState::Connected;
                    res.just_connected = true;
                    res.log = Some(format!("BIP OBEX connected (conn_id={conn_id:?})"));
                    if self.pending_handle.is_some() {
                        res.outbound.extend(self.begin_pending_get());
                    }
                } else {
                    self.state = BipState::Idle;
                    res.log = Some(format!("BIP OBEX CONNECT failed: 0x{code:02X}"));
                }
            }
            BipState::FetchingThumb | BipState::FetchingImgFallback => {
                let mut hdr_pos = 3usize;
                while hdr_pos < pkt.len() {
                    let hi = pkt[hdr_pos];
                    let encoding = hi >> 6;
                    match encoding {
                        0 | 1 => {
                            if hdr_pos + 3 > pkt.len() {
                                break;
                            }
                            let len = u16::from_be_bytes([pkt[hdr_pos + 1], pkt[hdr_pos + 2]]) as usize;
                            if len < 3 || hdr_pos + len > pkt.len() {
                                break;
                            }
                            let val = &pkt[hdr_pos + 3..hdr_pos + len];
                            if (hi == 0x48 || hi == 0x49)
                                && self.art_buf.len() + val.len() <= MAX_ART_BYTES
                            {
                                self.art_buf.extend_from_slice(val);
                            }
                            hdr_pos += len;
                        }
                        2 => {
                            if hdr_pos + 2 > pkt.len() {
                                break;
                            }
                            hdr_pos += 2;
                        }
                        3 => {
                            if hdr_pos + 5 > pkt.len() {
                                break;
                            }
                            if hi == 0xCB {
                                self.conn_id = Some(u32::from_be_bytes([
                                    pkt[hdr_pos + 1],
                                    pkt[hdr_pos + 2],
                                    pkt[hdr_pos + 3],
                                    pkt[hdr_pos + 4],
                                ]));
                            }
                            hdr_pos += 5;
                        }
                        _ => break,
                    }
                }

                if code == 0x90 {
                    // Continue -> send continuation GET Final
                    if let Some(cid_obex) = self.conn_id {
                        let next_get = build_obex_get_continue(cid_obex);
                        res.outbound.push(self.wrap_iframe(&next_get));
                    }
                } else if code == 0xA0 {
                    let art = std::mem::take(&mut self.art_buf);
                    let handle = self.active_handle.take().unwrap_or_default();
                    self.state = BipState::Connected;
                    if !art.is_empty() {
                        res.log = Some(format!(
                            "BIP fetched cover art for handle={handle} ({} bytes)",
                            art.len()
                        ));
                        res.completed_art = Some((handle, art));
                    }
                    if self.pending_handle.is_some() {
                        res.outbound.extend(self.begin_pending_get());
                    }
                } else if code >= 0xC0 {
                    // If thumbnail failed, try scaled GetImage fallback once
                    if self.state == BipState::FetchingThumb {
                        if let (Some(cid_obex), Some(handle)) =
                            (self.conn_id, self.active_handle.clone())
                        {
                            self.state = BipState::FetchingImgFallback;
                            self.art_buf.clear();
                            let req = build_obex_get_image(cid_obex, &handle, true);
                            res.outbound.push(self.wrap_iframe(&req));
                            res.log = Some(format!(
                                "BIP GetLinkedThumbnail 0x{code:02X}, trying GetImage fallback"
                            ));
                            return;
                        }
                    }
                    self.state = BipState::Connected;
                    self.art_buf.clear();
                    self.active_handle = None;
                    res.log = Some(format!("BIP GET error 0x{code:02X}"));
                    if self.pending_handle.is_some() {
                        res.outbound.extend(self.begin_pending_get());
                    }
                }
            }
            _ => {}
        }
    }
}

fn parse_obex_connection_id(hdrs: &[u8]) -> Option<u32> {
    let mut pos = 0usize;
    while pos < hdrs.len() {
        let hi = hdrs[pos];
        match hi >> 6 {
            0 | 1 => {
                if pos + 3 > hdrs.len() {
                    break;
                }
                let len = u16::from_be_bytes([hdrs[pos + 1], hdrs[pos + 2]]) as usize;
                if len < 3 || pos + len > hdrs.len() {
                    break;
                }
                pos += len;
            }
            2 => pos += 2,
            3 => {
                if pos + 5 > hdrs.len() {
                    break;
                }
                if hi == 0xCB {
                    return Some(u32::from_be_bytes([
                        hdrs[pos + 1],
                        hdrs[pos + 2],
                        hdrs[pos + 3],
                        hdrs[pos + 4],
                    ]));
                }
                pos += 5;
            }
            _ => break,
        }
    }
    None
}

fn build_obex_connect() -> Vec<u8> {
    // OBEX CONNECT (0x80): ver=0x10, flags=0x00, max_pkt=0x2000 (8192), Target=BIP_TARGET_UUID
    let total = 7 + 3 + BIP_TARGET_UUID.len();
    let mut v = Vec::with_capacity(total);
    v.push(0x80);
    v.extend_from_slice(&(total as u16).to_be_bytes());
    v.push(0x10);
    v.push(0x00);
    v.extend_from_slice(&0x2000u16.to_be_bytes());
    v.push(0x46); // Target
    v.extend_from_slice(&((3 + BIP_TARGET_UUID.len()) as u16).to_be_bytes());
    v.extend_from_slice(&BIP_TARGET_UUID);
    v
}

fn build_obex_get_image(conn_id: u32, handle: &str, use_img_descriptor: bool) -> Vec<u8> {
    let mut hdrs = Vec::new();
    // ConnectionId (0xCB)
    hdrs.push(0xCB);
    hdrs.extend_from_slice(&conn_id.to_be_bytes());

    // Type (0x42): "x-bt/img-thm\0" or "x-bt/img-img\0"
    let media_type: &[u8] = if use_img_descriptor {
        b"x-bt/img-img\0"
    } else {
        b"x-bt/img-thm\0"
    };
    hdrs.push(0x42);
    hdrs.extend_from_slice(&((3 + media_type.len()) as u16).to_be_bytes());
    hdrs.extend_from_slice(media_type);

    // BIP Img-Handle (0x30): UTF-16BE null-terminated string
    let utf16_units: Vec<u16> = handle.encode_utf16().chain(std::iter::once(0)).collect();
    let handle_byte_len = 3 + utf16_units.len() * 2;
    hdrs.push(0x30);
    hdrs.extend_from_slice(&(handle_byte_len as u16).to_be_bytes());
    for u in utf16_units {
        hdrs.extend_from_slice(&u.to_be_bytes());
    }

    if use_img_descriptor {
        // BIP Img-Descriptor (0x71)
        let desc = b"<image-descriptor version=\"1.0\">\n<image encoding=\"JPEG\" pixel=\"200*200\"/>\n</image-descriptor>";
        hdrs.push(0x71);
        hdrs.extend_from_slice(&((3 + desc.len()) as u16).to_be_bytes());
        hdrs.extend_from_slice(desc);
    }

    let total = 3 + hdrs.len();
    let mut v = Vec::with_capacity(total);
    v.push(0x83); // GET Final
    v.extend_from_slice(&(total as u16).to_be_bytes());
    v.extend_from_slice(&hdrs);
    v
}

fn build_obex_get_continue(conn_id: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(8);
    v.push(0x83); // GET Final
    v.extend_from_slice(&8u16.to_be_bytes());
    v.push(0xCB);
    v.extend_from_slice(&conn_id.to_be_bytes());
    v
}

#[allow(dead_code)]
fn _keep_mux_import() -> usize {
    std::mem::size_of::<L2capMux>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_matches_known_vector() {
        assert_eq!(crc16_l2cap(b"123456789"), 0xBB3D);
    }

    #[test]
    fn bip_client_connects_and_fetches_multi_chunk_artwork() {
        let mut client = BipCoverArtClient::new();
        let conn_frames = client.start_connect(0x0055, true);
        assert_eq!(conn_frames.len(), 1);
        assert_eq!(client.queue_handle("1000001").len(), 0); // Queued until connected

        // Simulate OBEX CONNECT Success (0xA0) with ConnectionId = 0x11223344
        let obex_conn_rsp = [
            0xA0, 0x00, 0x0C, 0x10, 0x00, 0x20, 0x00, 0xCB, 0x11, 0x22, 0x33, 0x44,
        ];
        let pdu1 = client.wrap_raw_for_test(0x0000, &obex_conn_rsp);
        let r1 = client.on_ertm_pdu(&pdu1);
        assert!(r1.just_connected);
        assert_eq!(client.state, BipState::FetchingThumb);
        // Should emit RR S-frame + initial OBEX GET I-frame
        assert_eq!(r1.outbound.len(), 2);

        // Simulate Continue (0x90) with Body [0xAA, 0xBB]
        let mut obex_cont = vec![0x90, 0x00, 0x08, 0x48, 0x00, 0x05, 0xAA, 0xBB];
        let _ = &mut obex_cont;
        let pdu2 = client.wrap_raw_for_test(0x0002, &obex_cont);
        let r2 = client.on_ertm_pdu(&pdu2);
        assert_eq!(r2.outbound.len(), 2); // RR + continue GET
        assert!(r2.completed_art.is_none());

        // Simulate Success (0xA0) with End-of-Body [0xCC, 0xDD]
        let obex_done = [0xA0, 0x00, 0x08, 0x49, 0x00, 0x05, 0xCC, 0xDD];
        let pdu3 = client.wrap_raw_for_test(0x0004, &obex_done);
        let r3 = client.on_ertm_pdu(&pdu3);
        assert_eq!(
            r3.completed_art,
            Some((String::from("1000001"), vec![0xAA, 0xBB, 0xCC, 0xDD]))
        );
        assert_eq!(client.state, BipState::Connected);
    }
}
