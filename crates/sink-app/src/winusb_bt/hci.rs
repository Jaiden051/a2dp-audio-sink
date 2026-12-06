/// Bluetooth Classic HCI packet builders and event parsers for USB HCI dongles.

pub const HCI_RESET: u16 = 0x0C03;
pub const HCI_SET_EVENT_MASK: u16 = 0x0C01;
pub const HCI_WRITE_LOCAL_NAME: u16 = 0x0C13;
pub const HCI_WRITE_SCAN_ENABLE: u16 = 0x0C1A;
pub const HCI_WRITE_CLASS_OF_DEVICE: u16 = 0x0C24;
pub const HCI_WRITE_INQUIRY_MODE: u16 = 0x0C45;
pub const HCI_WRITE_EXTENDED_INQUIRY_RESPONSE: u16 = 0x0C52;
pub const HCI_WRITE_SIMPLE_PAIRING_MODE: u16 = 0x0C56;
pub const HCI_WRITE_DEFAULT_LINK_POLICY_SETTINGS: u16 = 0x080F;
pub const HCI_READ_BUFFER_SIZE: u16 = 0x1005;
pub const HCI_READ_BD_ADDR: u16 = 0x1009;
pub const HCI_READ_LOCAL_VERSION_INFO: u16 = 0x1001;
pub const RTL_DOWNLOAD_CMD: u16 = 0xFC20;
pub const RTL_READ_ROM_VERSION: u16 = 0xFC6D;
pub const HCI_CREATE_CONNECTION: u16 = 0x0405;
pub const HCI_DISCONNECT: u16 = 0x0406;
pub const HCI_ACCEPT_CONNECTION_REQ: u16 = 0x0409;
pub const HCI_LINK_KEY_REQUEST_REPLY: u16 = 0x040B;
pub const HCI_LINK_KEY_REQUEST_NEG_REPLY: u16 = 0x040C;
pub const HCI_PIN_CODE_REQUEST_REPLY: u16 = 0x040D;
pub const HCI_AUTHENTICATION_REQUESTED: u16 = 0x0411;
pub const HCI_SET_CONNECTION_ENCRYPTION: u16 = 0x0413;
pub const HCI_IO_CAPABILITY_REQUEST_REPLY: u16 = 0x042B;
pub const HCI_USER_CONFIRMATION_REQUEST_REPLY: u16 = 0x042C;

pub fn parse_mac(mac: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = mac.split(':').collect();
    if parts.len() != 6 {
        return None;
    }
    let mut out = [0u8; 6];
    // HCI BD_ADDR is little-endian on the wire
    for i in 0..6 {
        out[5 - i] = u8::from_str_radix(parts[i], 16).ok()?;
    }
    Some(out)
}

pub fn format_bd_addr_le(addr: &[u8]) -> String {
    if addr.len() < 6 {
        return String::new();
    }
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        addr[5], addr[4], addr[3], addr[2], addr[1], addr[0]
    )
}

pub fn encode_link_key_hex(key: &[u8; 16]) -> String {
    key.iter().map(|b| format!("{b:02X}")).collect()
}

pub fn decode_link_key_hex(hex: &str) -> Option<[u8; 16]> {
    let s = hex.trim();
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

pub fn build_link_key_reply(bd_addr_le: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let mut p = Vec::with_capacity(22);
    p.extend_from_slice(&bd_addr_le[..6]);
    p.extend_from_slice(key);
    p
}

pub fn build_pin_code_reply(bd_addr_le: &[u8], pin: &str) -> Vec<u8> {
    let bytes = pin.as_bytes();
    let pin_len = bytes.len().min(16);
    let mut p = vec![0u8; 23];
    p[..6].copy_from_slice(&bd_addr_le[..6]);
    p[6] = pin_len as u8;
    p[7..7 + pin_len].copy_from_slice(&bytes[..pin_len]);
    p
}

pub fn build_write_local_name(name: &str) -> Vec<u8> {
    let mut buf = vec![0u8; 248];
    let bytes = name.as_bytes();
    let n = bytes.len().min(247);
    buf[..n].copy_from_slice(&bytes[..n]);
    buf
}

pub fn build_write_cod_audio_sink() -> Vec<u8> {
    // Class of Device: Audio/Video (0x04), Loudspeaker (0x14), Rendering + Audio service (0x240414)
    vec![0x14, 0x04, 0x24]
}

/// Build 241-byte Extended Inquiry Response (FEC_Required=0x00 + 240B EIR AD structs):
/// - Complete Local Name (0x09)
/// - Complete List of 16-bit Service Class UUIDs (0x03): 0x110B, 0x110D, 0x110E, 0x110C
pub fn build_eir_audio_sink(name: &str) -> Vec<u8> {
    let mut buf = vec![0u8; 241];
    buf[0] = 0x00; // FEC_Required = 0
    let mut pos = 1usize;

    let name_bytes = name.as_bytes();
    let n = name_bytes.len().min(200);
    if n > 0 && pos + 2 + n <= 241 {
        buf[pos] = (1 + n) as u8;
        buf[pos + 1] = 0x09; // Complete Local Name
        buf[pos + 2..pos + 2 + n].copy_from_slice(&name_bytes[..n]);
        pos += 2 + n;
    }

    let uuids: [u16; 4] = [0x110B, 0x110D, 0x110E, 0x110C];
    let uuid_ad_len = 1 + uuids.len() * 2;
    if pos + 1 + uuid_ad_len <= 241 {
        buf[pos] = uuid_ad_len as u8;
        buf[pos + 1] = 0x03; // Complete 16-bit Service Class UUIDs
        pos += 2;
        for u in uuids {
            buf[pos..pos + 2].copy_from_slice(&u.to_le_bytes());
            pos += 2;
        }
    }

    buf
}

pub fn build_create_connection(bd_addr_le: [u8; 6]) -> Vec<u8> {
    let mut p = Vec::with_capacity(13);
    p.extend_from_slice(&bd_addr_le);
    p.extend_from_slice(&0xCC18u16.to_le_bytes()); // Packet Type: DM1/DH1/DM3/DH3/DM5/DH5
    p.push(0x02); // Page Scan Repetition Mode: R2
    p.push(0x00); // Reserved
    p.extend_from_slice(&0x0000u16.to_le_bytes()); // Clock offset
    p.push(0x01); // Allow role switch
    p
}

/// Parse a Realtek `"Realtech"` EPATCH firmware blob for the given `rom_version` (`chip_id = rom_version + 1`),
/// returning `(fw_version, patch_bytes)` with the trailing 4 bytes set to `fw_version.to_le_bytes()`.
pub fn parse_rtl_epatch(fw: &[u8], rom_version: u8) -> Result<(u32, Vec<u8>), String> {
    if fw.len() < 14 || &fw[0..8] != b"Realtech" {
        return Err(String::from("Invalid Realtek EPATCH header"));
    }
    let fw_version = u32::from_le_bytes([fw[8], fw[9], fw[10], fw[11]]);
    let num_patches = u16::from_le_bytes([fw[12], fw[13]]) as usize;
    let table_end = 14usize
        .checked_add(num_patches * 8)
        .ok_or_else(|| String::from("Realtek EPATCH table overflow"))?;
    if table_end > fw.len() {
        return Err(String::from("Realtek EPATCH table truncated"));
    }

    let chip_id = (rom_version as u16).saturating_add(1);
    for i in 0..num_patches {
        let cid_off = 14 + i * 2;
        let len_off = 14 + num_patches * 2 + i * 2;
        let ptr_off = 14 + num_patches * 4 + i * 4;

        let cid = u16::from_le_bytes([fw[cid_off], fw[cid_off + 1]]);
        let plen = u16::from_le_bytes([fw[len_off], fw[len_off + 1]]) as usize;
        let poff = u32::from_le_bytes([fw[ptr_off], fw[ptr_off + 1], fw[ptr_off + 2], fw[ptr_off + 3]])
            as usize;

        if cid == chip_id {
            if plen < 4 || poff.saturating_add(plen) > fw.len() {
                return Err(format!(
                    "Realtek EPATCH entry for chip_id={chip_id} has invalid bounds (off={poff}, len={plen})"
                ));
            }
            let mut patch = fw[poff..poff + plen].to_vec();
            patch[plen - 4..plen].copy_from_slice(&fw_version.to_le_bytes());
            return Ok((fw_version, patch));
        }
    }

    Err(format!(
        "No Realtek EPATCH entry matching chip_id={chip_id} (rom_version={rom_version})"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_key_hex_and_reply_round_trip() {
        let key: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0xFE, 0xDC, 0xBA, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let hex = encode_link_key_hex(&key);
        assert_eq!(hex, "0123456789ABCDEFFEDCBA9876543210");
        assert_eq!(decode_link_key_hex(&hex), Some(key));
        assert_eq!(decode_link_key_hex("bad"), None);

        let bd = parse_mac("FC:6E:83:3F:DA:01").expect("mac");
        assert_eq!(format_bd_addr_le(&bd), "FC:6E:83:3F:DA:01");
        let reply = build_link_key_reply(&bd, &key);
        assert_eq!(reply.len(), 22);
        assert_eq!(&reply[..6], &bd);
        assert_eq!(&reply[6..], &key);
    }

    #[test]
    fn eir_and_pin_reply_have_expected_lengths_and_fields() {
        let eir = build_eir_audio_sink("A2DP Audio Sink");
        assert_eq!(eir.len(), 241);
        assert_eq!(eir[0], 0x00);
        assert_eq!(eir[1], 16);
        assert_eq!(eir[2], 0x09);
        assert_eq!(&eir[3..18], b"A2DP Audio Sink");
        assert_eq!(eir[18], 9);
        assert_eq!(eir[19], 0x03);
        assert_eq!(&eir[20..28], &[0x0B, 0x11, 0x0D, 0x11, 0x0E, 0x11, 0x0C, 0x11]);

        let bd = parse_mac("FC:6E:83:3F:DA:01").expect("mac");
        let pin = build_pin_code_reply(&bd, "0000");
        assert_eq!(pin.len(), 23);
        assert_eq!(&pin[..6], &bd);
        assert_eq!(pin[6], 4);
        assert_eq!(&pin[7..11], b"0000");
        assert!(pin[11..].iter().all(|&b| b == 0));
    }

    #[test]
    fn parse_rtl_epatch_selects_chip_id_and_writes_fw_version_tail() {
        let mut blob = Vec::new();
        blob.extend_from_slice(b"Realtech");
        let fw_ver: u32 = 0xD899_64CD;
        blob.extend_from_slice(&fw_ver.to_le_bytes());
        blob.extend_from_slice(&2u16.to_le_bytes()); // 2 entries
        // chip_ids: [1, 2]
        blob.extend_from_slice(&1u16.to_le_bytes());
        blob.extend_from_slice(&2u16.to_le_bytes());
        // patch lengths: [6, 8]
        blob.extend_from_slice(&6u16.to_le_bytes());
        blob.extend_from_slice(&8u16.to_le_bytes());
        // patch offsets: entry 0 at 30, entry 1 at 36
        blob.extend_from_slice(&30u32.to_le_bytes());
        blob.extend_from_slice(&36u32.to_le_bytes());
        assert_eq!(blob.len(), 30);
        blob.extend_from_slice(&[0x11, 0x22, 0, 0, 0, 0]);
        blob.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD, 0x01, 0x02, 0x03, 0x04]);

        let (ver, patch) = parse_rtl_epatch(&blob, 1).expect("chip_id=2 selected");
        assert_eq!(ver, fw_ver);
        assert_eq!(patch.len(), 8);
        assert_eq!(&patch[0..4], &[0xAA, 0xBB, 0xCC, 0xDD]);
        assert_eq!(&patch[4..8], &fw_ver.to_le_bytes());
    }
}
