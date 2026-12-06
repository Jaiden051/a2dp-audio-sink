/// Minimal Bluetooth SDP responder advertising A2DP Audio Sink (0x110B),
/// AVRCP Controller (0x110E/0x110F), and AVRCP Target Category 2 (0x110C)
/// for the WinUSB 2nd-dongle backend.

pub fn handle_sdp_request(pdu: &[u8]) -> Option<Vec<u8>> {
    if pdu.len() < 5 {
        return None;
    }
    let pdu_id = pdu[0];
    let txn_id = &pdu[1..3];
    let body_params = &pdu[5..];

    match pdu_id {
        // SDP_ServiceSearchRequest (0x02)
        0x02 => {
            let mut handles: Vec<u32> = Vec::new();
            if contains_uuid16(body_params, 0x0100) || contains_uuid16(body_params, 0x1002) {
                handles.extend_from_slice(&[0x0001_0001, 0x0001_0002, 0x0001_0003]);
            } else {
                if contains_uuid16(body_params, 0x110B) || contains_uuid16(body_params, 0x110D) {
                    handles.push(0x0001_0001);
                }
                if contains_uuid16(body_params, 0x110E) || contains_uuid16(body_params, 0x110F) {
                    handles.push(0x0001_0002);
                }
                if contains_uuid16(body_params, 0x110C) || contains_uuid16(body_params, 0x110E) {
                    handles.push(0x0001_0003);
                }
            }
            let mut body = Vec::new();
            body.extend_from_slice(&(handles.len() as u16).to_be_bytes());
            body.extend_from_slice(&(handles.len() as u16).to_be_bytes());
            for h in handles {
                body.extend_from_slice(&h.to_be_bytes());
            }
            body.push(0x00); // ContinuationState = 0
            Some(wrap_sdp(0x03, txn_id, &body))
        }
        // SDP_ServiceSearchAttributeRequest (0x06)
        0x06 => {
            // Search pattern sits before MaxAttributeByteCount; slice out just the DES pattern if valid
            let pattern = extract_search_pattern(body_params);
            let mut attr_list = Vec::new();
            let all_services = contains_uuid16(pattern, 0x0100) || contains_uuid16(pattern, 0x1002);
            if all_services || contains_uuid16(pattern, 0x110B) || contains_uuid16(pattern, 0x110D) {
                attr_list.extend_from_slice(&build_a2dp_sink_record());
            }
            if all_services || contains_uuid16(pattern, 0x110E) || contains_uuid16(pattern, 0x110F) {
                attr_list.extend_from_slice(&build_avrcp_ct_record());
            }
            if all_services || contains_uuid16(pattern, 0x110C) || contains_uuid16(pattern, 0x110E) {
                attr_list.extend_from_slice(&build_avrcp_tg_record());
            }
            let seq = wrap_seq(&attr_list);
            let mut body = Vec::new();
            body.extend_from_slice(&(seq.len() as u16).to_be_bytes());
            body.extend_from_slice(&seq);
            body.push(0x00); // ContinuationState = 0
            Some(wrap_sdp(0x07, txn_id, &body))
        }
        // SDP_ServiceAttributeRequest (0x04)
        0x04 if pdu.len() >= 9 => {
            let handle = u32::from_be_bytes([pdu[5], pdu[6], pdu[7], pdu[8]]);
            let rec = match handle {
                0x0001_0002 => build_avrcp_ct_record(),
                0x0001_0003 => build_avrcp_tg_record(),
                _ => build_a2dp_sink_record(),
            };
            let mut body = Vec::new();
            body.extend_from_slice(&(rec.len() as u16).to_be_bytes());
            body.extend_from_slice(&rec);
            body.push(0x00);
            Some(wrap_sdp(0x05, txn_id, &body))
        }
        _ => None,
    }
}

fn extract_search_pattern(params: &[u8]) -> &[u8] {
    if params.len() >= 2 && params[0] == 0x35 {
        let end = (2 + params[1] as usize).min(params.len());
        return &params[..end];
    }
    if params.len() >= 3 && params[0] == 0x36 {
        let len = u16::from_be_bytes([params[1], params[2]]) as usize;
        let end = (3 + len).min(params.len());
        return &params[..end];
    }
    params
}

fn contains_uuid16(data: &[u8], uuid: u16) -> bool {
    let hi = (uuid >> 8) as u8;
    let lo = (uuid & 0xFF) as u8;
    data.windows(2).any(|w| w[0] == hi && w[1] == lo)
}

fn wrap_sdp(pdu_id: u8, txn_id: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + body.len());
    out.push(pdu_id);
    out.extend_from_slice(txn_id);
    out.extend_from_slice(&(body.len() as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}

fn wrap_seq(inner: &[u8]) -> Vec<u8> {
    if inner.len() <= 255 {
        let mut v = vec![0x35, inner.len() as u8];
        v.extend_from_slice(inner);
        v
    } else {
        let mut v = vec![0x36];
        v.extend_from_slice(&(inner.len() as u16).to_be_bytes());
        v.extend_from_slice(inner);
        v
    }
}

fn attr_u32(id: u16, val: u32) -> Vec<u8> {
    let mut v = vec![0x09];
    v.extend_from_slice(&id.to_be_bytes());
    v.push(0x0A);
    v.extend_from_slice(&val.to_be_bytes());
    v
}

fn attr_u16(id: u16, val: u16) -> Vec<u8> {
    let mut v = vec![0x09];
    v.extend_from_slice(&id.to_be_bytes());
    v.push(0x09);
    v.extend_from_slice(&val.to_be_bytes());
    v
}

fn build_a2dp_sink_record() -> Vec<u8> {
    let mut attrs = Vec::new();
    attrs.extend_from_slice(&attr_u32(0x0000, 0x0001_0001));
    // ServiceClassIDList: AudioSink (0x110B)
    attrs.extend_from_slice(&[0x09, 0x00, 0x01, 0x35, 0x03, 0x19, 0x11, 0x0B]);
    // ProtocolDescriptorList: L2CAP(0x0100, PSM=0x0019), AVDTP(0x0019, v1.3=0x0103)
    attrs.extend_from_slice(&[
        0x09, 0x00, 0x04, 0x35, 0x10, 0x35, 0x06, 0x19, 0x01, 0x00, 0x09, 0x00, 0x19, 0x35, 0x06,
        0x19, 0x00, 0x19, 0x09, 0x01, 0x03,
    ]);
    // BrowseGroupList (0x0005): PublicBrowseRoot (0x1002)
    attrs.extend_from_slice(&[0x09, 0x00, 0x05, 0x35, 0x03, 0x19, 0x10, 0x02]);
    // BluetoothProfileDescriptorList: A2DP (0x110D, v1.3=0x0103)
    attrs.extend_from_slice(&[
        0x09, 0x00, 0x09, 0x35, 0x08, 0x35, 0x06, 0x19, 0x11, 0x0D, 0x09, 0x01, 0x03,
    ]);
    // SupportedFeatures (0x0311): Speaker (0x0001)
    attrs.extend_from_slice(&attr_u16(0x0311, 0x0001));
    wrap_seq(&attrs)
}

fn build_avrcp_ct_record() -> Vec<u8> {
    let mut attrs = Vec::new();
    attrs.extend_from_slice(&attr_u32(0x0000, 0x0001_0002));
    // ServiceClassIDList: AV_RemoteControl (0x110E), AV_RemoteControlController (0x110F)
    attrs.extend_from_slice(&[
        0x09, 0x00, 0x01, 0x35, 0x06, 0x19, 0x11, 0x0E, 0x19, 0x11, 0x0F,
    ]);
    // ProtocolDescriptorList: L2CAP(0x0100, PSM=0x0017), AVCTP(0x0017, v1.4=0x0104)
    attrs.extend_from_slice(&[
        0x09, 0x00, 0x04, 0x35, 0x10, 0x35, 0x06, 0x19, 0x01, 0x00, 0x09, 0x00, 0x17, 0x35, 0x06,
        0x19, 0x00, 0x17, 0x09, 0x01, 0x04,
    ]);
    // BrowseGroupList (0x0005): PublicBrowseRoot (0x1002)
    attrs.extend_from_slice(&[0x09, 0x00, 0x05, 0x35, 0x03, 0x19, 0x10, 0x02]);
    // BluetoothProfileDescriptorList: AVRCP (0x110E, v1.6=0x0106)
    attrs.extend_from_slice(&[
        0x09, 0x00, 0x09, 0x35, 0x08, 0x35, 0x06, 0x19, 0x11, 0x0E, 0x09, 0x01, 0x06,
    ]);
    // SupportedFeatures (0x0311): Category 1 Player/Recorder + Cover Art (GetImageProps 0x0080 | GetImage 0x0100 | GetLinkedThumb 0x0200)
    attrs.extend_from_slice(&attr_u16(0x0311, 0x0381));
    wrap_seq(&attrs)
}

fn build_avrcp_tg_record() -> Vec<u8> {
    let mut attrs = Vec::new();
    attrs.extend_from_slice(&attr_u32(0x0000, 0x0001_0003));
    // ServiceClassIDList: AV_RemoteControlTarget (0x110C)
    attrs.extend_from_slice(&[0x09, 0x00, 0x01, 0x35, 0x03, 0x19, 0x11, 0x0C]);
    // ProtocolDescriptorList: L2CAP(0x0100, PSM=0x0017), AVCTP(0x0017, v1.4=0x0104)
    attrs.extend_from_slice(&[
        0x09, 0x00, 0x04, 0x35, 0x10, 0x35, 0x06, 0x19, 0x01, 0x00, 0x09, 0x00, 0x17, 0x35, 0x06,
        0x19, 0x00, 0x17, 0x09, 0x01, 0x04,
    ]);
    // BrowseGroupList (0x0005): PublicBrowseRoot (0x1002)
    attrs.extend_from_slice(&[0x09, 0x00, 0x05, 0x35, 0x03, 0x19, 0x10, 0x02]);
    // BluetoothProfileDescriptorList: AVRCP (0x110E, v1.6=0x0106)
    attrs.extend_from_slice(&[
        0x09, 0x00, 0x09, 0x35, 0x08, 0x35, 0x06, 0x19, 0x11, 0x0E, 0x09, 0x01, 0x06,
    ]);
    // SupportedFeatures (0x0311): Category 2 Monitor/Amplifier (Absolute Volume)
    attrs.extend_from_slice(&attr_u16(0x0311, 0x0002));
    wrap_seq(&attrs)
}

/// Build an SDP_ServiceSearchAttributeRequest (0x06) querying AV_RemoteControlTarget (0x110C)
/// for all attributes (0x0000..=0xFFFF) so we can discover Cover Art BIP/OBEX L2CAP PSM.
pub fn build_sdp_avrcp_tg_search_attr_req(txn_id: u16) -> Vec<u8> {
    let body: [u8; 15] = [
        0x35, 0x03, 0x19, 0x11, 0x0C, // ServiceSearchPattern: [UUID16(0x110C)]
        0xFF, 0xFF, // MaxAttributeByteCount = 65535
        0x35, 0x05, 0x0A, 0x00, 0x00, 0xFF, 0xFF, // AttributeIDList: range 0x0000..=0xFFFF
        0x00, // ContinuationState = 0
    ];
    let mut full = Vec::with_capacity(5 + body.len());
    full.push(0x06);
    full.extend_from_slice(&txn_id.to_be_bytes());
    full.extend_from_slice(&(body.len() as u16).to_be_bytes());
    full.extend_from_slice(&body);
    full
}

/// Parse an SDP element header, returning `(tag, payload_slice, next_offset)`.
fn read_des_elem(data: &[u8], pos: usize) -> Option<(u8, &[u8], usize)> {
    if pos >= data.len() {
        return None;
    }
    let desc = data[pos];
    let elem_type = desc >> 3;
    let size_idx = desc & 0x07;
    if elem_type == 0 {
        return Some((desc, &[], pos + 1));
    }
    let (hdr_len, val_len) = match size_idx {
        0 => (1, 1),
        1 => (1, 2),
        2 => (1, 4),
        3 => (1, 8),
        4 => (1, 16),
        5 => {
            if pos + 2 > data.len() {
                return None;
            }
            (2, data[pos + 1] as usize)
        }
        6 => {
            if pos + 3 > data.len() {
                return None;
            }
            (3, u16::from_be_bytes([data[pos + 1], data[pos + 2]]) as usize)
        }
        7 => {
            if pos + 5 > data.len() {
                return None;
            }
            (
                5,
                u32::from_be_bytes([data[pos + 1], data[pos + 2], data[pos + 3], data[pos + 4]])
                    as usize,
            )
        }
        _ => return None,
    };
    let start = pos + hdr_len;
    let end = start.checked_add(val_len)?;
    if end > data.len() {
        return None;
    }
    Some((desc, &data[start..end], end))
}

fn find_obex_psm_in_des(des_bytes: &[u8]) -> Option<u16> {
    // Check if this sequence itself is a ProtocolDescriptorList containing L2CAP(PSM) + OBEX(0x0008).
    let mut l2cap_psm: Option<u16> = None;
    let mut has_obex = false;
    let mut pos = 0usize;
    while pos < des_bytes.len() {
        let Some((desc, body, next)) = read_des_elem(des_bytes, pos) else {
            break;
        };
        pos = next;
        let elem_type = desc >> 3;
        if elem_type == 6 || elem_type == 7 {
            // Recurse into inner DES/DEA first
            if let Some(psm) = find_obex_psm_in_des(body) {
                return Some(psm);
            }
            // Also inspect if this inner DES is a single protocol entry [UUID, param...]
            if let Some((_, p_uuid, p_next)) = read_des_elem(body, 0) {
                if p_uuid == [0x01, 0x00] {
                    if let Some((p_desc, p_val, _)) = read_des_elem(body, p_next) {
                        if p_desc == 0x09 && p_val.len() == 2 {
                            l2cap_psm = Some(u16::from_be_bytes([p_val[0], p_val[1]]));
                        }
                    }
                } else if p_uuid == [0x00, 0x08] {
                    has_obex = true;
                }
            }
        }
    }
    if has_obex {
        if let Some(psm) = l2cap_psm {
            if psm >= 0x1001 {
                return Some(psm);
            }
        }
    }
    None
}

/// Extract the dynamic L2CAP PSM for AVRCP 1.6 Cover Art (BIP/OBEX) from an
/// SDP_ServiceSearchAttributeResponse (0x07).
pub fn parse_sdp_cover_art_psm(pdu: &[u8]) -> Option<u16> {
    if pdu.len() < 8 || pdu[0] != 0x07 {
        return None;
    }
    let attr_list_len = u16::from_be_bytes([pdu[5], pdu[6]]) as usize;
    let end = (7 + attr_list_len).min(pdu.len());
    find_obex_psm_in_des(&pdu[7..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdp_search_returns_all_three_handles_for_l2cap_and_avrcp_tg() {
        // ServiceSearchRequest for L2CAP (0x0100)
        let req_l2cap = [0x02, 0x00, 0x01, 0x00, 0x05, 0x35, 0x03, 0x19, 0x01, 0x00];
        let rsp = handle_sdp_request(&req_l2cap).expect("l2cap rsp");
        assert_eq!(rsp[0], 0x03);
        // 3 handles -> Total=3, Current=3, then handles 00010001, 00010002, 00010003
        assert_eq!(u16::from_be_bytes([rsp[5], rsp[6]]), 3);
        assert!(rsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x01]));
        assert!(rsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x02]));
        assert!(rsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x03]));

        // ServiceSearchRequest specifically for AVRCP Target (0x110C)
        let req_tg = [0x02, 0x00, 0x02, 0x00, 0x05, 0x35, 0x03, 0x19, 0x11, 0x0C];
        let rsp_tg = handle_sdp_request(&req_tg).expect("tg rsp");
        assert_eq!(u16::from_be_bytes([rsp_tg[5], rsp_tg[6]]), 1);
        assert!(rsp_tg.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x03]));
    }

    #[test]
    fn sdp_search_attribute_includes_avrcp_tg_category2() {
        // ServiceSearchAttributeRequest for L2CAP (0x0100), MaxAttrByteCount=0xFFFF
        let req = [
            0x06, 0x00, 0x03, 0x00, 0x0B, 0x35, 0x03, 0x19, 0x01, 0x00, 0xFF, 0xFF, 0x35, 0x03,
            0x09, 0x00, 0x00,
        ];
        let rsp = handle_sdp_request(&req).expect("attr rsp");
        assert_eq!(rsp[0], 0x07);
        assert!(rsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x03]));
        // Category 2 feature attribute: 0x0311 = 0x0002 -> [09, 03, 11, 09, 00, 02]
        assert!(rsp
            .windows(6)
            .any(|w| w == [0x09, 0x03, 0x11, 0x09, 0x00, 0x02]));

        // ServiceAttributeRequest directly for handle 0x00010003
        let req_h3 = [0x04, 0x00, 0x04, 0x00, 0x06, 0x00, 0x01, 0x00, 0x03, 0xFF, 0xFF];
        let rsp_h3 = handle_sdp_request(&req_h3).expect("handle 3 rsp");
        assert_eq!(rsp_h3[0], 0x05);
        assert!(rsp_h3
            .windows(6)
            .any(|w| w == [0x09, 0x03, 0x11, 0x09, 0x00, 0x02]));
    }

    #[test]
    fn sdp_public_browse_root_returns_all_three_services() {
        let search_pub = [0x02, 0x00, 0x05, 0x00, 0x05, 0x35, 0x03, 0x19, 0x10, 0x02];
        let rsp = handle_sdp_request(&search_pub).expect("pub browse search");
        assert_eq!(u16::from_be_bytes([rsp[5], rsp[6]]), 3);

        let attr_pub = [
            0x06, 0x00, 0x06, 0x00, 0x0B, 0x35, 0x03, 0x19, 0x10, 0x02, 0xFF, 0xFF, 0x35, 0x03,
            0x09, 0x00, 0x00,
        ];
        let attr_rsp = handle_sdp_request(&attr_pub).expect("pub browse attr");
        assert!(attr_rsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x01]));
        assert!(attr_rsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x02]));
        assert!(attr_rsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x03]));
    }

    #[test]
    fn sdp_avrcp_uuid_returns_both_ct_and_tg_category2() {
        let search = [0x02, 0x00, 0x07, 0x00, 0x05, 0x35, 0x03, 0x19, 0x11, 0x0E];
        let srsp = handle_sdp_request(&search).expect("search 0x110E");
        assert_eq!(u16::from_be_bytes([srsp[5], srsp[6]]), 2);
        assert!(srsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x02]));
        assert!(srsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x03]));

        let attr = [
            0x06, 0x00, 0x08, 0x00, 0x0B, 0x35, 0x03, 0x19, 0x11, 0x0E, 0xFF, 0xFF, 0x35, 0x03,
            0x09, 0x00, 0x00,
        ];
        let arsp = handle_sdp_request(&attr).expect("attr 0x110E");
        assert!(arsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x02]));
        assert!(arsp.windows(4).any(|w| w == [0x00, 0x01, 0x00, 0x03]));
        assert!(arsp
            .windows(6)
            .any(|w| w == [0x09, 0x03, 0x11, 0x09, 0x00, 0x02]));
    }

    #[test]
    fn parses_cover_art_obex_psm_from_sdp_response() {
        // Simulate AttributeList with AdditionalProtocolDescriptorLists (0x000D):
        // Stack 1: AVCTP Browsing (PSM 0x001B)
        let stack1 = vec![
            0x35, 0x0D, // DES len 13
            0x35, 0x06, 0x19, 0x01, 0x00, 0x09, 0x00, 0x1B, // L2CAP + PSM 0x001B
            0x35, 0x03, 0x19, 0x00, 0x17, // AVCTP
        ];
        // Stack 2: L2CAP PSM 0x1005 + OBEX (0x0008)
        let stack2 = vec![
            0x35, 0x0D, // DES len 13
            0x35, 0x06, 0x19, 0x01, 0x00, 0x09, 0x10, 0x05, // L2CAP + PSM 0x1005
            0x35, 0x03, 0x19, 0x00, 0x08, // OBEX
        ];
        let mut stacks = Vec::new();
        stacks.extend_from_slice(&stack1);
        stacks.extend_from_slice(&stack2);
        let outer_lists = wrap_seq(&stacks);
        let mut attrs = Vec::new();
        attrs.extend_from_slice(&attr_u16(0x0311, 0x0381));
        attrs.extend_from_slice(&[0x09, 0x00, 0x0D]);
        attrs.extend_from_slice(&outer_lists);
        let record = wrap_seq(&attrs);
        let attr_lists = wrap_seq(&record);

        let mut body = Vec::new();
        body.extend_from_slice(&(attr_lists.len() as u16).to_be_bytes());
        body.extend_from_slice(&attr_lists);
        body.push(0x00);
        let rsp = wrap_sdp(0x07, &[0x00, 0x01], &body);

        assert_eq!(parse_sdp_cover_art_psm(&rsp), Some(0x1005));
    }
}
