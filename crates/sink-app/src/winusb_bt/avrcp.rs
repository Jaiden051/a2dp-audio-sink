/// AVRCP 1.6 Controller (CT) + Category-2 Target (TG Absolute Volume) over AVCTP (PSM 0x0017).

#[derive(Debug, Clone, Default)]
pub struct AvrcpTrackMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover_art_handle: String,
    pub playing: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AvrcpStepResult {
    pub outbound: Vec<Vec<u8>>,
    pub metadata_updated: bool,
    pub set_local_volume: Option<u8>,
}

const BT_SIG_ID: [u8; 3] = [0x00, 0x19, 0x58];

/// Build an AVRCP PASS THROUGH command (pressed + released pair) for a key opcode:
/// Play=0x44, Pause=0x46, Forward=0x4B, Backward=0x4C.
pub fn build_passthrough_pair(txn: u8, op_id: u8) -> [Vec<u8>; 2] {
    let press = vec![
        ((txn & 0x0F) << 4) | 0x00, // AVCTP single packet, command (CR=0)
        0x11,
        0x0E, // Profile ID: AVRCP (0x110E)
        0x00, // CType = CONTROL
        0x48, // Subunit = Panel (9 << 3)
        0x7C, // Opcode = PASS THROUGH
        op_id & 0x7F,
        0x00, // Data len = 0
    ];
    let release = vec![
        (((txn.wrapping_add(1)) & 0x0F) << 4) | 0x00,
        0x11,
        0x0E,
        0x00,
        0x48,
        0x7C,
        (op_id & 0x7F) | 0x80,
        0x00,
    ];
    [press, release]
}

fn build_vendor_pdu(txn: u8, cr_bit: u8, ctype: u8, pdu_id: u8, params: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(13 + params.len());
    v.push(((txn & 0x0F) << 4) | (cr_bit & 0x02));
    v.push(0x11);
    v.push(0x0E);
    v.push(ctype & 0x0F);
    v.push(0x48); // Panel subunit
    v.push(0x00); // Opcode = VENDOR DEPENDENT
    v.extend_from_slice(&BT_SIG_ID);
    v.push(pdu_id);
    v.push(0x00); // PacketType = Single
    v.extend_from_slice(&(params.len() as u16).to_be_bytes());
    v.extend_from_slice(params);
    v
}

/// Build an AVRCP Vendor-Dependent GetElementAttributes (PDU 0x20) request for
/// Title (1), Artist (2), Album (3), and Default Cover Art Handle (8).
pub fn build_get_element_attributes(txn: u8) -> Vec<u8> {
    let mut params = Vec::with_capacity(25);
    params.extend_from_slice(&[0u8; 8]); // Identifier = PLAYING (0)
    params.push(4); // 4 attributes
    params.extend_from_slice(&1u32.to_be_bytes()); // Title
    params.extend_from_slice(&2u32.to_be_bytes()); // Artist
    params.extend_from_slice(&3u32.to_be_bytes()); // Album
    params.extend_from_slice(&8u32.to_be_bytes()); // Default Cover Art (BIP Img-Handle)
    build_vendor_pdu(txn, 0x00, 0x01, 0x20, &params)
}

pub fn build_get_play_status(txn: u8) -> Vec<u8> {
    build_vendor_pdu(txn, 0x00, 0x01, 0x30, &[])
}

pub fn build_register_notification(txn: u8, event_id: u8) -> Vec<u8> {
    build_vendor_pdu(txn, 0x00, 0x03, 0x31, &[event_id, 0x00, 0x00, 0x00, 0x00])
}

pub fn parse_avrcp_response(pkt: &[u8], meta: &mut AvrcpTrackMetadata) -> bool {
    if pkt.len() < 13 || pkt[5] != 0x00 || pkt[6..9] != BT_SIG_ID {
        return false;
    }
    let pdu_id = pkt[9];
    if pdu_id == 0x20 && pkt.len() >= 14 {
        meta.cover_art_handle.clear();
        let num_attrs = pkt[13] as usize;
        let mut pos = 14usize;
        for _ in 0..num_attrs {
            if pos + 8 > pkt.len() {
                break;
            }
            let attr_id = u32::from_be_bytes([pkt[pos], pkt[pos + 1], pkt[pos + 2], pkt[pos + 3]]);
            let _charset = u16::from_be_bytes([pkt[pos + 4], pkt[pos + 5]]);
            let val_len = u16::from_be_bytes([pkt[pos + 6], pkt[pos + 7]]) as usize;
            pos += 8;
            if pos + val_len > pkt.len() {
                break;
            }
            let text = String::from_utf8_lossy(&pkt[pos..pos + val_len]).to_string();
            pos += val_len;
            match attr_id {
                1 => meta.title = text,
                2 => meta.artist = text,
                3 => meta.album = text,
                8 => meta.cover_art_handle = text.trim_matches('\0').trim().to_string(),
                _ => {}
            }
        }
        return true;
    }
    if pdu_id == 0x30 && pkt.len() >= 22 {
        meta.playing = pkt[21] == 0x01;
        return true;
    }
    false
}

pub struct AvrcpEngine {
    pub meta: AvrcpTrackMetadata,
    pub sync_volume: bool,
    pub next_txn: u8,
    pub remote_vol_notify_txn: Option<u8>,
    pub local_vol_7bit: u8,
}

impl AvrcpEngine {
    pub fn new(sync_volume: bool, initial_vol_7bit: u8) -> Self {
        Self {
            meta: AvrcpTrackMetadata::default(),
            sync_volume,
            next_txn: 1,
            remote_vol_notify_txn: None,
            local_vol_7bit: initial_vol_7bit.min(127),
        }
    }

    fn alloc_txn(&mut self) -> u8 {
        let t = self.next_txn & 0x0F;
        self.next_txn = (self.next_txn.wrapping_add(1)) & 0x0F;
        t
    }

    pub fn initial_ct_requests(&mut self) -> Vec<Vec<u8>> {
        let t1 = self.alloc_txn();
        let t2 = self.alloc_txn();
        let t3 = self.alloc_txn();
        let t4 = self.alloc_txn();
        vec![
            build_get_play_status(t1),
            build_get_element_attributes(t2),
            build_register_notification(t3, 0x01), // PlaybackStatusChanged
            build_register_notification(t4, 0x02), // TrackChanged
        ]
    }

    pub fn request_element_attributes(&mut self) -> Vec<u8> {
        let t = self.alloc_txn();
        build_get_element_attributes(t)
    }

    pub fn handle_avctp_pdu(&mut self, pkt: &[u8]) -> AvrcpStepResult {
        let mut res = AvrcpStepResult::default();
        if pkt.len() < 6 {
            return res;
        }
        // Only handle single-packet AVRCP (0x110E)
        if pkt[1] != 0x11 || pkt[2] != 0x0E {
            return res;
        }

        let txn = (pkt[0] >> 4) & 0x0F;
        let is_response = (pkt[0] & 0x02) != 0;
        let ctype = pkt[3] & 0x0F;
        let opcode = pkt[5];

        if !is_response {
            // Incoming Command (Phone CT -> Our TG)
            match opcode {
                // UNIT INFO (0x30)
                0x30 => {
                    res.outbound.push(vec![
                        (txn << 4) | 0x02,
                        0x11,
                        0x0E,
                        0x0C, // STABLE
                        0xFF, // UNIT
                        0x30,
                        0x07,
                        0x48,
                        0x00,
                        0x19,
                        0x58,
                    ]);
                }
                // SUBUNIT INFO (0x31)
                0x31 => {
                    res.outbound.push(vec![
                        (txn << 4) | 0x02,
                        0x11,
                        0x0E,
                        0x0C, // STABLE
                        0xFF, // UNIT
                        0x31,
                        0x07,
                        0x48,
                        0xFF,
                        0xFF,
                        0xFF,
                    ]);
                }
                // VENDOR DEPENDENT (0x00)
                0x00 if pkt.len() >= 13 && pkt[6..9] == BT_SIG_ID => {
                    let pdu_id = pkt[9];
                    match pdu_id {
                        // GetCapabilities (0x10)
                        0x10 if pkt.len() >= 14 => {
                            let cap_id = pkt[13];
                            match cap_id {
                                0x02 => {
                                    // Company IDs supported: BT SIG (0x001958)
                                    res.outbound.push(build_vendor_pdu(
                                        txn,
                                        0x02,
                                        0x0C, // STABLE
                                        0x10,
                                        &[0x02, 0x01, 0x00, 0x19, 0x58],
                                    ));
                                }
                                0x03 => {
                                    // Events supported: EVENT_VOLUME_CHANGED (0x0D) when sync enabled
                                    if self.sync_volume {
                                        res.outbound.push(build_vendor_pdu(
                                            txn,
                                            0x02,
                                            0x0C,
                                            0x10,
                                            &[0x03, 0x01, 0x0D],
                                        ));
                                    } else {
                                        res.outbound.push(build_vendor_pdu(
                                            txn,
                                            0x02,
                                            0x0C,
                                            0x10,
                                            &[0x03, 0x00],
                                        ));
                                    }
                                }
                                _ => {
                                    res.outbound.push(build_vendor_pdu(
                                        txn,
                                        0x02,
                                        0x0A, // REJECTED
                                        0x10,
                                        &[0x01],
                                    ));
                                }
                            }
                        }
                        // RegisterNotification (0x31)
                        0x31 if pkt.len() >= 14 => {
                            let event_id = pkt[13];
                            if event_id == 0x0D && self.sync_volume {
                                self.remote_vol_notify_txn = Some(txn);
                                res.outbound.push(build_vendor_pdu(
                                    txn,
                                    0x02,
                                    0x0F, // INTERIM
                                    0x31,
                                    &[0x0D, self.local_vol_7bit & 0x7F],
                                ));
                            } else {
                                res.outbound.push(build_vendor_pdu(
                                    txn,
                                    0x02,
                                    0x0A, // REJECTED
                                    0x31,
                                    &[0x01],
                                ));
                            }
                        }
                        // SetAbsoluteVolume (0x50)
                        0x50 if pkt.len() >= 14 => {
                            let vol = pkt[13] & 0x7F;
                            self.local_vol_7bit = vol;
                            res.outbound.push(build_vendor_pdu(
                                txn,
                                0x02,
                                0x09, // ACCEPTED
                                0x50,
                                &[vol],
                            ));
                            if self.sync_volume {
                                res.set_local_volume = Some(vol);
                            }
                        }
                        _ => {
                            res.outbound.push(build_vendor_pdu(
                                txn,
                                0x02,
                                0x08, // NOT IMPLEMENTED
                                pdu_id,
                                &[],
                            ));
                        }
                    }
                }
                _ => {}
            }
            return res;
        }

        // Incoming Response (Phone TG -> Our CT)
        if pkt.len() < 13 || opcode != 0x00 || pkt[6..9] != BT_SIG_ID {
            return res;
        }
        let pdu_id = pkt[9];
        match pdu_id {
            0x20 | 0x30 => {
                if parse_avrcp_response(pkt, &mut self.meta) {
                    res.metadata_updated = true;
                }
            }
            0x31 if pkt.len() >= 14 => {
                let event_id = pkt[13];
                match event_id {
                    // EVENT_PLAYBACK_STATUS_CHANGED
                    0x01 if pkt.len() >= 15 => {
                        self.meta.playing = pkt[14] == 0x01;
                        res.metadata_updated = true;
                        if ctype == 0x0D {
                            let t = self.alloc_txn();
                            res.outbound.push(build_register_notification(t, 0x01));
                        }
                    }
                    // EVENT_TRACK_CHANGED
                    0x02 => {
                        if ctype == 0x0D {
                            let t1 = self.alloc_txn();
                            let t2 = self.alloc_txn();
                            res.outbound.push(build_register_notification(t1, 0x02));
                            res.outbound.push(build_get_element_attributes(t2));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        res
    }

    pub fn notify_local_volume_changed(&mut self, vol_7bit: u8) -> Option<Vec<u8>> {
        let clamped = vol_7bit & 0x7F;
        self.local_vol_7bit = clamped;
        if !self.sync_volume {
            return None;
        }
        let txn = self.remote_vol_notify_txn.take()?;
        Some(build_vendor_pdu(
            txn,
            0x02,
            0x0D, // CHANGED
            0x31,
            &[0x0D, clamped],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_element_attributes_length_matches_payload() {
        let pkt = build_get_element_attributes(2);
        let param_len = u16::from_be_bytes([pkt[11], pkt[12]]) as usize;
        assert_eq!(param_len, 25);
        assert_eq!(pkt.len(), 13 + param_len);
    }

    #[test]
    fn parses_cover_art_handle_attribute() {
        let mut params = vec![2u8];
        params.extend_from_slice(&1u32.to_be_bytes());
        params.extend_from_slice(&0x006Au16.to_be_bytes());
        params.extend_from_slice(&5u16.to_be_bytes());
        params.extend_from_slice(b"Track");
        params.extend_from_slice(&8u32.to_be_bytes());
        params.extend_from_slice(&0x006Au16.to_be_bytes());
        params.extend_from_slice(&7u16.to_be_bytes());
        params.extend_from_slice(b"1000004");
        let rsp = build_vendor_pdu(3, 0x02, 0x0C, 0x20, &params);
        let mut meta = AvrcpTrackMetadata::default();
        assert!(parse_avrcp_response(&rsp, &mut meta));
        assert_eq!(meta.title, "Track");
        assert_eq!(meta.cover_art_handle, "1000004");
    }

    #[test]
    fn ct_parses_metadata_playstatus_and_track_changed_notifications() {
        let mut engine = AvrcpEngine::new(true, 64);
        let init = engine.initial_ct_requests();
        assert_eq!(init.len(), 4);

        // Simulated GetElementAttributes response with Title="Song A" & Artist="Artist B"
        let mut params = vec![2u8]; // 2 attrs
        params.extend_from_slice(&1u32.to_be_bytes());
        params.extend_from_slice(&0x006Au16.to_be_bytes());
        params.extend_from_slice(&6u16.to_be_bytes());
        params.extend_from_slice(b"Song A");
        params.extend_from_slice(&2u32.to_be_bytes());
        params.extend_from_slice(&0x006Au16.to_be_bytes());
        params.extend_from_slice(&8u16.to_be_bytes());
        params.extend_from_slice(b"Artist B");
        let rsp_meta = build_vendor_pdu(2, 0x02, 0x0C, 0x20, &params);
        let r1 = engine.handle_avctp_pdu(&rsp_meta);
        assert!(r1.metadata_updated);
        assert_eq!(engine.meta.title, "Song A");
        assert_eq!(engine.meta.artist, "Artist B");

        // Simulated GetPlayStatus response: playing = 0x01
        let rsp_play = build_vendor_pdu(1, 0x02, 0x0C, 0x30, &[0, 0, 1, 0, 0, 0, 0, 10, 0x01]);
        let r2 = engine.handle_avctp_pdu(&rsp_play);
        assert!(r2.metadata_updated);
        assert!(engine.meta.playing);

        // Simulated TRACK_CHANGED CHANGED (0x0D) notification -> re-registers + requests metadata
        let rsp_track = build_vendor_pdu(4, 0x02, 0x0D, 0x31, &[0x02, 0, 0, 0, 0, 0, 0, 0, 1]);
        let r3 = engine.handle_avctp_pdu(&rsp_track);
        assert_eq!(r3.outbound.len(), 2);
        assert_eq!(r3.outbound[0][9], 0x31);
        assert_eq!(r3.outbound[1][9], 0x20);
    }

    #[test]
    fn tg_handles_capabilities_volume_notification_and_set_absolute_volume() {
        let mut engine = AvrcpEngine::new(true, 64);

        // Phone CT queries GetCapabilities(0x03)
        let cap_cmd = build_vendor_pdu(5, 0x00, 0x01, 0x10, &[0x03]);
        let cap_res = engine.handle_avctp_pdu(&cap_cmd);
        assert_eq!(cap_res.outbound.len(), 1);
        assert_eq!(cap_res.outbound[0][3] & 0x0F, 0x0C); // STABLE
        assert_eq!(&cap_res.outbound[0][13..], &[0x03, 0x01, 0x0D]);

        // Phone CT sends RegisterNotification(EVENT_VOLUME_CHANGED = 0x0D)
        let reg_cmd = build_vendor_pdu(6, 0x00, 0x03, 0x31, &[0x0D, 0, 0, 0, 0]);
        let reg_res = engine.handle_avctp_pdu(&reg_cmd);
        assert_eq!(reg_res.outbound.len(), 1);
        assert_eq!(reg_res.outbound[0][0], (6 << 4) | 0x02);
        assert_eq!(reg_res.outbound[0][3] & 0x0F, 0x0F); // INTERIM
        assert_eq!(&reg_res.outbound[0][13..], &[0x0D, 64]);

        // Phone CT sends SetAbsoluteVolume(100)
        let set_cmd = build_vendor_pdu(7, 0x00, 0x00, 0x50, &[100]);
        let set_res = engine.handle_avctp_pdu(&set_cmd);
        assert_eq!(set_res.set_local_volume, Some(100));
        assert_eq!(set_res.outbound.len(), 1);
        assert_eq!(set_res.outbound[0][3] & 0x0F, 0x09); // ACCEPTED
        assert_eq!(&set_res.outbound[0][13..], &[100]);

        // Local Windows volume changes to 88 -> emits CHANGED (0x0D) using txn 6
        let chg = engine
            .notify_local_volume_changed(88)
            .expect("changed notification");
        assert_eq!(chg[0], (6 << 4) | 0x02);
        assert_eq!(chg[3] & 0x0F, 0x0D); // CHANGED
        assert_eq!(&chg[13..], &[0x0D, 88]);
        assert!(engine.notify_local_volume_changed(90).is_none());
    }
}
