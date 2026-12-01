/// Minimal Bluetooth SDP responder advertising A2DP Audio Sink (0x110B)
/// and AVRCP Controller (0x110E) for the WinUSB 2nd-dongle backend.

pub fn handle_sdp_request(pdu: &[u8]) -> Option<Vec<u8>> {
    if pdu.len() < 5 {
        return None;
    }
    let pdu_id = pdu[0];
    let txn_id = &pdu[1..3];

    match pdu_id {
        // SDP_ServiceSearchRequest (0x02)
        0x02 => {
            let handles: &[u32] = if contains_uuid16(pdu, 0x110B) || contains_uuid16(pdu, 0x110D) {
                &[0x0001_0001]
            } else if contains_uuid16(pdu, 0x110E) || contains_uuid16(pdu, 0x110F) {
                &[0x0001_0002]
            } else if contains_uuid16(pdu, 0x0100) {
                &[0x0001_0001, 0x0001_0002]
            } else {
                &[]
            };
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
            let mut attr_list = Vec::new();
            if contains_uuid16(pdu, 0x110B) || contains_uuid16(pdu, 0x110D) || contains_uuid16(pdu, 0x0100) {
                attr_list.extend_from_slice(&build_a2dp_sink_record());
            }
            if contains_uuid16(pdu, 0x110E) || contains_uuid16(pdu, 0x110F) || contains_uuid16(pdu, 0x0100) {
                attr_list.extend_from_slice(&build_avrcp_ct_record());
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
            let rec = if handle == 0x0001_0002 {
                build_avrcp_ct_record()
            } else {
                build_a2dp_sink_record()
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
    // BluetoothProfileDescriptorList: AVRCP (0x110E, v1.6=0x0106)
    attrs.extend_from_slice(&[
        0x09, 0x00, 0x09, 0x35, 0x08, 0x35, 0x06, 0x19, 0x11, 0x0E, 0x09, 0x01, 0x06,
    ]);
    // SupportedFeatures (0x0311): Category 1 Player/Recorder
    attrs.extend_from_slice(&attr_u16(0x0311, 0x0001));
    wrap_seq(&attrs)
}
