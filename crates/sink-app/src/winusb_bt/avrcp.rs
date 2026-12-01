/// Minimal AVRCP Controller (AVCTP PSM 0x0017) frame builders & metadata parser.

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct AvrcpTrackMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
}

/// Build an AVRCP PASS THROUGH command (pressed + released pair) for a key opcode:
/// Play=0x44, Pause=0x46, Forward=0x4B, Backward=0x4C.
pub fn build_passthrough_pair(txn: u8, op_id: u8) -> [Vec<u8>; 2] {
    let press = vec![
        (txn << 4) | 0x00, // AVCTP single packet, command
        0x11,
        0x0E, // Profile ID: AVRCP (0x110E)
        0x00, // CType = CONTROL
        0x48, // Subunit = Panel (9 << 3)
        0x7C, // Opcode = PASS THROUGH
        op_id & 0x7F,
        0x00, // Data len = 0
    ];
    let release = vec![
        (((txn + 1) & 0x0F) << 4) | 0x00,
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

/// Build an AVRCP Vendor-Dependent GetElementAttributes (PDU 0x20) request for Title, Artist, Album.
pub fn build_get_element_attributes(txn: u8) -> Vec<u8> {
    let mut v = vec![
        (txn << 4) | 0x00,
        0x11,
        0x0E,
        0x01, // STATUS
        0x48, // Panel subunit
        0x00, // VENDOR DEPENDENT
        0x00,
        0x19,
        0x58, // BT SIG Company ID
        0x20, // GetElementAttributes
        0x00, // PacketType = Single
        0x00,
        0x1D, // Parameter length = 29
    ];
    v.extend_from_slice(&[0u8; 8]); // Identifier = PLAYING (0)
    v.push(3); // 3 attributes
    v.extend_from_slice(&1u32.to_be_bytes()); // Title
    v.extend_from_slice(&2u32.to_be_bytes()); // Artist
    v.extend_from_slice(&3u32.to_be_bytes()); // Album
    v
}

pub fn parse_avrcp_response(pkt: &[u8], meta: &mut AvrcpTrackMetadata) -> bool {
    // Strip 3-byte AVCTP header + 3-byte AV/C + 3-byte BT SIG ID => PDU starts at offset 9
    if pkt.len() < 14 {
        return false;
    }
    let pdu_id = pkt[9];
    if pdu_id == 0x20 && pkt.len() >= 14 {
        // GetElementAttributes response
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
                _ => {}
            }
        }
        return true;
    }
    false
}
