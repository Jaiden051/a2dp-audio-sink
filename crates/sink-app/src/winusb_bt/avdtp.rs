use crate::config::PreferredCodec;

pub const SEID_SBC: u8 = 1;
pub const SEID_AAC: u8 = 2;
pub const SEID_APTX: u8 = 3;
pub const SEID_APTX_HD: u8 = 4;
pub const SEID_LDAC: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NegotiatedCodec {
    Sbc,
    Aac,
    Aptx,
    AptxHd,
    Ldac,
}

impl NegotiatedCodec {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sbc => "SBC",
            Self::Aac => "AAC",
            Self::Aptx => "aptX",
            Self::AptxHd => "aptX HD",
            Self::Ldac => "LDAC",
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
            PreferredCodec::AutoBest => vec![SEID_LDAC, SEID_APTX_HD, SEID_APTX, SEID_AAC, SEID_SBC],
            PreferredCodec::Ldac => vec![SEID_LDAC, SEID_SBC],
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
                    SEID_LDAC => {
                        // Vendor(0xFF), Sony 0x0000012D, Codec 0x00AA, Freq 0x3C (44.1/48/88.2/96k), ChMode 0x07
                        rsp.extend_from_slice(&[
                            0x07, 0x0A, 0x00, 0xFF, 0x2D, 0x01, 0x00, 0x00, 0xAA, 0x00, 0x3C, 0x07,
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
                    SEID_LDAC => {
                        self.active_codec = NegotiatedCodec::Ldac;
                        self.sample_rate = 96000;
                    }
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
                if let Some(sr) = parse_sample_rate_from_caps(&pdu[4..], self.active_codec) {
                    self.sample_rate = sr;
                }
                Some(vec![(txn_label << 4) | 0x02, 0x03])
            }
            // AVDTP_RECONFIGURE (0x05)
            0x05 => {
                if pdu.len() >= 3 {
                    if let Some(sr) = parse_sample_rate_from_caps(&pdu[3..], self.active_codec) {
                        self.sample_rate = sr;
                    }
                }
                Some(vec![(txn_label << 4) | 0x02, 0x05])
            }
            // AVDTP_OPEN (0x06), AVDTP_START (0x07), AVDTP_CLOSE (0x08), AVDTP_SUSPEND (0x09)
            0x06 => Some(vec![(txn_label << 4) | 0x02, 0x06]),
            0x07 => {
                self.streaming = true;
                Some(vec![(txn_label << 4) | 0x02, 0x07])
            }
            0x08 | 0x09 | 0x0A => {
                self.streaming = false;
                Some(vec![(txn_label << 4) | 0x02, sig_id])
            }
            // AVDTP_DELAYREPORT (0x0D)
            0x0D => Some(vec![(txn_label << 4) | 0x02, 0x0D]),
            _ => Some(vec![(txn_label << 4) | 0x03, sig_id, 0x19]), // NOT_SUPPORTED_COMMAND
        }
    }
}

fn parse_sample_rate_from_caps(caps: &[u8], active: NegotiatedCodec) -> Option<u32> {
    let mut pos = 0usize;
    while pos + 2 <= caps.len() {
        let cat = caps[pos];
        let len = caps[pos + 1] as usize;
        pos += 2;
        if pos + len > caps.len() {
            break;
        }
        let info = &caps[pos..pos + len];
        pos += len;
        if cat != 0x07 || info.len() < 2 {
            continue;
        }
        let codec_type = info[1];
        match (active, codec_type) {
            (NegotiatedCodec::Sbc, 0x00) if info.len() >= 6 => {
                let f = info[2];
                return if f & 0x10 != 0 {
                    Some(48000)
                } else if f & 0x20 != 0 {
                    Some(44100)
                } else if f & 0x40 != 0 {
                    Some(32000)
                } else if f & 0x80 != 0 {
                    Some(16000)
                } else {
                    None
                };
            }
            (NegotiatedCodec::Aac, 0x02) if info.len() >= 6 => {
                return if info[4] & 0x80 != 0 {
                    Some(48000)
                } else if info[3] & 0x01 != 0 {
                    Some(44100)
                } else {
                    None
                };
            }
            (NegotiatedCodec::Aptx | NegotiatedCodec::AptxHd, 0xFF) if info.len() >= 9 => {
                return if info[8] & 0x10 != 0 {
                    Some(48000)
                } else if info[8] & 0x20 != 0 {
                    Some(44100)
                } else {
                    None
                };
            }
            (NegotiatedCodec::Ldac, 0xFF) if info.len() >= 10 => {
                return if info[8] & 0x04 != 0 {
                    Some(96000)
                } else if info[8] & 0x08 != 0 {
                    Some(88200)
                } else if info[8] & 0x10 != 0 {
                    Some(48000)
                } else if info[8] & 0x20 != 0 {
                    Some(44100)
                } else {
                    None
                };
            }
            _ => {}
        }
    }
    None
}

/// Strip standard 12-byte RTP header (+ CSRC / extension / padding if present) from AVDTP media packet.
pub fn strip_rtp_header(pkt: &[u8]) -> Option<&[u8]> {
    if pkt.len() < 12 || (pkt[0] >> 6) != 2 {
        return None;
    }
    let has_padding = (pkt[0] & 0x20) != 0;
    let has_ext = (pkt[0] & 0x10) != 0;
    let cc = (pkt[0] & 0x0F) as usize;
    let mut off = 12 + cc * 4;
    if has_ext {
        if off + 4 > pkt.len() {
            return None;
        }
        let ext_words = u16::from_be_bytes([pkt[off + 2], pkt[off + 3]]) as usize;
        off += 4 + ext_words * 4;
    }
    let mut end = pkt.len();
    if has_padding && end > off {
        let pad_len = pkt[end - 1] as usize;
        if pad_len > 0 && end - pad_len >= off {
            end -= pad_len;
        }
    }
    if off <= end {
        Some(&pkt[off..end])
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
    fn avdtp_auto_best_prioritizes_ldac_then_aptx_hd() {
        let s = AvdtpSession::new(PreferredCodec::AutoBest);
        assert_eq!(
            s.advertised_seids(),
            vec![SEID_LDAC, SEID_APTX_HD, SEID_APTX, SEID_AAC, SEID_SBC]
        );
    }

    #[test]
    fn avdtp_advertises_and_configures_ldac() {
        let mut s = AvdtpSession::new(PreferredCodec::Ldac);
        assert_eq!(s.advertised_seids(), vec![SEID_LDAC, SEID_SBC]);
        let caps = s.handle_signaling(&[0x10, 0x02, SEID_LDAC << 2]).expect("ldac caps");
        assert!(caps.windows(6).any(|w| w == [0x2D, 0x01, 0x00, 0x00, 0xAA, 0x00]));

        // SetConfiguration LDAC at 96kHz (info[8] = 0x04)
        let cfg_96 = [
            0x20, 0x03, SEID_LDAC << 2, 0x04,
            0x07, 0x0A, 0x00, 0xFF, 0x2D, 0x01, 0x00, 0x00, 0xAA, 0x00, 0x04, 0x01,
        ];
        let _ = s.handle_signaling(&cfg_96);
        assert_eq!(s.active_codec, NegotiatedCodec::Ldac);
        assert_eq!(s.sample_rate, 96000);

        // Reconfigure LDAC to 48kHz (info[8] = 0x10)
        let cfg_48 = [
            0x30, 0x05, SEID_LDAC << 2,
            0x07, 0x0A, 0x00, 0xFF, 0x2D, 0x01, 0x00, 0x00, 0xAA, 0x00, 0x10, 0x01,
        ];
        let _ = s.handle_signaling(&cfg_48);
        assert_eq!(s.sample_rate, 48000);
    }

    #[test]
    fn strip_rtp_header_handles_extension_and_padding() {
        let mut pkt = vec![0xB0, 0x60, 0, 1, 0, 0, 0, 10, 0, 0, 0, 2]; // v=2, pad=1, ext=1
        pkt.extend_from_slice(&[0xBE, 0xDE, 0x00, 0x01, 0x11, 0x22, 0x33, 0x44]); // 1 ext word
        pkt.extend_from_slice(&[0xAA, 0xBB, 0xCC]); // payload
        pkt.extend_from_slice(&[0x00, 0x00, 0x03]); // 3 padding bytes
        assert_eq!(strip_rtp_header(&pkt), Some(&[0xAA, 0xBB, 0xCC][..]));
        assert_eq!(strip_rtp_header(&[0x00; 12]), None); // wrong RTP version
    }

    #[test]
    fn avdtp_parses_sample_rate_and_accepts_delay_report_and_abort() {
        let mut s = AvdtpSession::new(PreferredCodec::AutoBest);
        // SetConfiguration SEID_SBC with 48kHz (0x10)
        let cfg_sbc = [
            0x10,
            0x03,
            SEID_SBC << 2,
            0x04,
            0x01,
            0x00,
            0x07,
            0x06,
            0x00,
            0x00,
            0x11,
            0xFF,
            0x02,
            0x35,
        ];
        let rsp = s.handle_signaling(&cfg_sbc).expect("sbc cfg");
        assert_eq!(rsp[0] & 0x03, 0x02);
        assert_eq!(s.sample_rate, 48000);

        // SetConfiguration SEID_AAC with 48kHz (info[4] & 0x80)
        let cfg_aac = [
            0x20,
            0x03,
            SEID_AAC << 2,
            0x04,
            0x07,
            0x08,
            0x00,
            0x02,
            0x80,
            0x00,
            0x88,
            0x84,
            0xE2,
            0x00,
        ];
        let _ = s.handle_signaling(&cfg_aac);
        assert_eq!(s.sample_rate, 48000);

        // SetConfiguration SEID_APTX_HD with 44.1kHz (info[8] & 0x20)
        let cfg_aptx = [
            0x30,
            0x03,
            SEID_APTX_HD << 2,
            0x04,
            0x07,
            0x0D,
            0x00,
            0xFF,
            0xD7,
            0x00,
            0x00,
            0x00,
            0x24,
            0x00,
            0x22,
            0x00,
            0x00,
            0x00,
            0x00,
        ];
        let _ = s.handle_signaling(&cfg_aptx);
        assert_eq!(s.sample_rate, 44100);

        // Start then DelayReport then Abort
        let _ = s.handle_signaling(&[0x40, 0x07]);
        assert!(s.streaming);
        let dr = s.handle_signaling(&[0x50, 0x0D, 0x04, 0x00, 0x10]).expect("delayreport");
        assert_eq!(dr, vec![0x52, 0x0D]);
        let ab = s.handle_signaling(&[0x60, 0x0A, 0x04]).expect("abort");
        assert_eq!(ab, vec![0x62, 0x0A]);
        assert!(!s.streaming);
    }
}
