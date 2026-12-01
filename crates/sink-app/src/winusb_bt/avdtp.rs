use crate::config::PreferredCodec;

pub const SEID_SBC: u8 = 1;
pub const SEID_AAC: u8 = 2;
pub const SEID_APTX: u8 = 3;
pub const SEID_APTX_HD: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NegotiatedCodec {
    Sbc,
    Aac,
    Aptx,
    AptxHd,
}

impl NegotiatedCodec {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sbc => "SBC",
            Self::Aac => "AAC",
            Self::Aptx => "aptX",
            Self::AptxHd => "aptX HD",
        }
    }
}

pub struct AvdtpSession {
    pub preferred: PreferredCodec,
    pub active_codec: NegotiatedCodec,
    pub sample_rate: u32,
    pub streaming: bool,
}

impl AvdtpSession {
    pub fn new(preferred: PreferredCodec) -> Self {
        Self {
            preferred,
            active_codec: NegotiatedCodec::Sbc,
            sample_rate: 44100,
            streaming: false,
        }
    }

    pub fn advertised_seids(&self) -> Vec<u8> {
        match self.preferred {
            PreferredCodec::AutoBest => vec![SEID_APTX_HD, SEID_APTX, SEID_AAC, SEID_SBC],
            PreferredCodec::AptxHd => vec![SEID_APTX_HD, SEID_SBC],
            PreferredCodec::Aptx => vec![SEID_APTX, SEID_SBC],
            PreferredCodec::Aac => vec![SEID_AAC, SEID_SBC],
            PreferredCodec::Sbc => vec![SEID_SBC],
        }
    }

    pub fn handle_signaling(&mut self, pdu: &[u8]) -> Option<Vec<u8>> {
        if pdu.len() < 2 {
            return None;
        }
        let txn_label = pdu[0] >> 4;
        let msg_type = pdu[0] & 0x03; // 0 = Command, 2 = ResponseAccept
        let sig_id = pdu[1] & 0x3F;
        if msg_type != 0 {
            return None;
        }

        match sig_id {
            // AVDTP_DISCOVER (0x01)
            0x01 => {
                let mut rsp = vec![(txn_label << 4) | 0x02, 0x01];
                for seid in self.advertised_seids() {
                    rsp.push(seid << 2); // in_use=0
                    rsp.push(0x08); // MediaType=Audio(0), TSEP=SNK(1)
                }
                Some(rsp)
            }
            // AVDTP_GET_CAPABILITIES (0x02) or AVDTP_GET_ALL_CAPABILITIES (0x0C)
            0x02 | 0x0C if pdu.len() >= 3 => {
                let seid = pdu[2] >> 2;
                let mut rsp = vec![(txn_label << 4) | 0x02, sig_id];
                // Media Transport category (0x01, len=0)
                rsp.extend_from_slice(&[0x01, 0x00]);
                // Media Codec category (0x07)
                match seid {
                    SEID_SBC => {
                        // Audio(0x00), SBC(0x00), 16k-48k | Mono-JointStereo, 4-16 blocks | 4-8 subbands | SNR+Loudness, min_bp=2, max_bp=53
                        rsp.extend_from_slice(&[0x07, 0x06, 0x00, 0x00, 0xFF, 0xFF, 0x02, 0x35]);
                    }
                    SEID_AAC => {
                        // Audio(0x00), MPEG-2,4 AAC(0x02), ObjectType=MPEG2/4 AAC LC, 44.1/48k, 1/2ch, VBR+320kbps
                        rsp.extend_from_slice(&[
                            0x07, 0x08, 0x00, 0x02, 0xC0, 0x01, 0x8C, 0x84, 0xE2, 0x00,
                        ]);
                    }
                    SEID_APTX => {
                        // Vendor(0xFF), CSR/Qualcomm 0x004F, Codec 0x0001, 44.1/48k + Stereo
                        rsp.extend_from_slice(&[
                            0x07, 0x09, 0x00, 0xFF, 0x4F, 0x00, 0x00, 0x00, 0x01, 0x00, 0x32,
                        ]);
                    }
                    SEID_APTX_HD => {
                        // Vendor(0xFF), Qualcomm 0x00D7, Codec 0x0024, 44.1/48k + Stereo + 4 reserved bytes
                        rsp.extend_from_slice(&[
                            0x07, 0x0D, 0x00, 0xFF, 0xD7, 0x00, 0x00, 0x00, 0x24, 0x00, 0x32, 0x00,
                            0x00, 0x00, 0x00,
                        ]);
                    }
                    _ => return Some(vec![(txn_label << 4) | 0x03, sig_id, 0x12]), // BAD_ACP_SEID
                }
                Some(rsp)
            }
            // AVDTP_SET_CONFIGURATION (0x03)
            0x03 if pdu.len() >= 4 => {
                let acp_seid = pdu[2] >> 2;
                match acp_seid {
                    SEID_APTX_HD => {
                        self.active_codec = NegotiatedCodec::AptxHd;
                        self.sample_rate = 48000;
                    }
                    SEID_APTX => {
                        self.active_codec = NegotiatedCodec::Aptx;
                        self.sample_rate = 48000;
                    }
                    SEID_AAC => {
                        self.active_codec = NegotiatedCodec::Aac;
                        self.sample_rate = 44100;
                    }
                    _ => {
                        self.active_codec = NegotiatedCodec::Sbc;
                        self.sample_rate = 44100;
                    }
                }
                Some(vec![(txn_label << 4) | 0x02, 0x03])
            }
            // AVDTP_OPEN (0x06), AVDTP_START (0x07), AVDTP_CLOSE (0x08), AVDTP_SUSPEND (0x09)
            0x06 => Some(vec![(txn_label << 4) | 0x02, 0x06]),
            0x07 => {
                self.streaming = true;
                Some(vec![(txn_label << 4) | 0x02, 0x07])
            }
            0x08 | 0x09 => {
                self.streaming = false;
                Some(vec![(txn_label << 4) | 0x02, sig_id])
            }
            _ => Some(vec![(txn_label << 4) | 0x03, sig_id, 0x19]), // NOT_SUPPORTED_COMMAND
        }
    }
}

/// Strip standard 12-byte RTP header (+ CSRC / extension if present) from AVDTP media packet.
pub fn strip_rtp_header(pkt: &[u8]) -> Option<&[u8]> {
    if pkt.len() < 12 {
        return None;
    }
    let cc = (pkt[0] & 0x0F) as usize;
    let has_ext = (pkt[0] & 0x10) != 0;
    let mut off = 12 + cc * 4;
    if has_ext {
        if off + 4 > pkt.len() {
            return None;
        }
        let ext_words = u16::from_be_bytes([pkt[off + 2], pkt[off + 3]]) as usize;
        off += 4 + ext_words * 4;
    }
    if off <= pkt.len() {
        Some(&pkt[off..])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avdtp_respects_per_device_codec_preferences() {
        let mut s_aptx = AvdtpSession::new(PreferredCodec::Aptx);
        let seids = s_aptx.advertised_seids();
        assert_eq!(seids, vec![SEID_APTX, SEID_SBC]);

        // Discover
        let rsp = s_aptx.handle_signaling(&[0x00, 0x01]).expect("discover");
        assert_eq!(rsp[0] & 0x03, 0x02); // Accept
        assert_eq!(rsp[2] >> 2, SEID_APTX);

        // Set Configuration to SEID_APTX
        let _ = s_aptx.handle_signaling(&[0x10, 0x03, SEID_APTX << 2, 0x04]);
        assert_eq!(s_aptx.active_codec, NegotiatedCodec::Aptx);
    }

    #[test]
    fn avdtp_auto_best_prioritizes_aptx_hd_first() {
        let s = AvdtpSession::new(PreferredCodec::AutoBest);
        assert_eq!(
            s.advertised_seids(),
            vec![SEID_APTX_HD, SEID_APTX, SEID_AAC, SEID_SBC]
        );
    }
}
