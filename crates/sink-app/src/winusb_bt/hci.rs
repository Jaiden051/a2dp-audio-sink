/// Minimal Bluetooth Classic HCI packet builders and event parsers for USB HCI dongles.

pub const HCI_RESET: u16 = 0x0C03;
pub const HCI_SET_EVENT_MASK: u16 = 0x0C01;
pub const HCI_WRITE_LOCAL_NAME: u16 = 0x0C13;
pub const HCI_WRITE_SCAN_ENABLE: u16 = 0x0C1A;
pub const HCI_WRITE_CLASS_OF_DEVICE: u16 = 0x0C24;
pub const HCI_WRITE_SIMPLE_PAIRING_MODE: u16 = 0x0C56;
pub const HCI_CREATE_CONNECTION: u16 = 0x0405;
pub const HCI_DISCONNECT: u16 = 0x0406;
pub const HCI_ACCEPT_CONNECTION_REQ: u16 = 0x0409;
pub const HCI_LINK_KEY_REQUEST_REPLY: u16 = 0x040B;
pub const HCI_LINK_KEY_REQUEST_NEG_REPLY: u16 = 0x040C;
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
}
