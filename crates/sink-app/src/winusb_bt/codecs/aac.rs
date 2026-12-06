use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_AAC};

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bits(&mut self, n: usize) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        if n > 32 || self.bit_pos + n > self.data.len() * 8 {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..n {
            let b = (self.data[self.bit_pos / 8] >> (7 - (self.bit_pos % 8))) & 1;
            val = (val << 1) | (b as u32);
            self.bit_pos += 1;
        }
        Some(val)
    }

    fn skip_bits(&mut self, n: usize) -> Option<()> {
        if self.bit_pos + n > self.data.len() * 8 {
            return None;
        }
        self.bit_pos += n;
        Some(())
    }

    fn bits_left(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.bit_pos)
    }
}

#[derive(Debug, Clone)]
pub struct LatmMuxConfig {
    pub num_sub_frames: usize,
    pub frame_length_type: u8,
    pub sample_rate: u32,
    #[allow(dead_code)]
    pub channels: u8,
    pub asc_bytes: Vec<u8>,
}

impl Default for LatmMuxConfig {
    fn default() -> Self {
        Self {
            num_sub_frames: 1,
            frame_length_type: 0,
            sample_rate: 44100,
            channels: 2,
            // AAC-LC (2), 44100Hz (idx=4), 2ch -> 0x12, 0x10
            asc_bytes: vec![0x12, 0x10],
        }
    }
}

const AAC_SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

fn latm_get_value(br: &mut BitReader<'_>) -> Option<u32> {
    let bytes = br.read_bits(2)? as usize + 1;
    br.read_bits(bytes * 8)
}

fn parse_stream_mux_config(br: &mut BitReader<'_>) -> Option<LatmMuxConfig> {
    let version = br.read_bits(1)?;
    let version_a = if version == 1 { br.read_bits(1)? } else { 0 };
    if version_a != 0 {
        return None;
    }
    if version == 1 {
        let _ = latm_get_value(br)?; // taraBufferFullness
    }
    let _all_same_time = br.read_bits(1)?;
    let num_sub_frames = br.read_bits(6)? as usize + 1;
    let num_program = br.read_bits(4)? as usize;
    let num_layer = br.read_bits(3)? as usize;
    if num_program != 0 || num_layer != 0 {
        // Fallback if multi-program LATM appears; standard A2DP uses single program/layer
    }

    if version == 1 {
        let _asc_len = latm_get_value(br)?;
    }
    // Parse AudioSpecificConfig (standard 2+ bytes AAC-LC)
    let obj_type = br.read_bits(5)? as u16;
    let sr_idx = br.read_bits(4)? as u16;
    let sample_rate = if sr_idx == 15 {
        br.read_bits(24)?
    } else {
        AAC_SAMPLE_RATES.get(sr_idx as usize).copied().unwrap_or(44100)
    };
    let ch_cfg = br.read_bits(4)? as u16;
    // GASpecificConfig for AAC-LC (obj_type 2): frameLengthFlag(1) + dependsOnCoreCoder(1) + extensionFlag(1)
    let frame_len_flag = br.read_bits(1)? as u16;
    let depends_core = br.read_bits(1)? as u16;
    if depends_core == 1 {
        let _ = br.skip_bits(14)?;
    }
    let ext_flag = br.read_bits(1)? as u16;

    let asc_u16 = ((obj_type & 0x1F) << 11)
        | ((sr_idx & 0x0F) << 7)
        | ((ch_cfg & 0x0F) << 3)
        | ((frame_len_flag & 1) << 2)
        | ((depends_core & 1) << 1)
        | (ext_flag & 1);
    let asc_bytes = asc_u16.to_be_bytes().to_vec();

    let frame_length_type = br.read_bits(3)? as u8;
    match frame_length_type {
        0 => {
            let _buf_fullness = br.read_bits(8)?;
        }
        1 => {
            let _frame_len = br.read_bits(9)?;
        }
        3..=5 => {
            let _celp_idx = br.read_bits(6)?;
        }
        6 | 7 => {
            let _hvxc_idx = br.read_bits(1)?;
        }
        _ => {}
    }

    let other_data = br.read_bits(1)?;
    if other_data == 1 {
        if version == 1 {
            let _ = latm_get_value(br)?;
        } else {
            loop {
                let esc = br.read_bits(1)?;
                let _tmp = br.read_bits(8)?;
                if esc == 0 {
                    break;
                }
            }
        }
    }
    let crc_present = br.read_bits(1)?;
    if crc_present == 1 {
        let _ = br.skip_bits(8)?;
    }

    Some(LatmMuxConfig {
        num_sub_frames,
        frame_length_type,
        sample_rate,
        channels: if ch_cfg == 1 { 1 } else { 2 },
        asc_bytes,
    })
}

/// Parses an RFC 3016 A2DP LATM `AudioMuxElement(muxConfigPresent=1)` into raw AAC Access Units.
pub fn parse_latm_audio_mux_element(
    payload: &[u8],
    config: &mut LatmMuxConfig,
) -> Result<(Vec<Vec<u8>>, bool), String> {
    if payload.len() < 2 {
        return Err("LATM payload too short".into());
    }
    // Optional LOAS sync header (0x2B7)
    let slice = if payload.len() > 3 && payload[0] == 0x56 && (payload[1] & 0xE0) == 0xE0 {
        &payload[3..]
    } else {
        payload
    };

    let mut br = BitReader::new(slice);
    let use_same_mux = br.read_bits(1).ok_or("EOF useSameStreamMux")?;
    let mut cfg_changed = false;
    if use_same_mux == 0 {
        if let Some(new_cfg) = parse_stream_mux_config(&mut br) {
            cfg_changed = new_cfg.asc_bytes != config.asc_bytes || new_cfg.sample_rate != config.sample_rate;
            *config = new_cfg;
        } else {
            return Err("Invalid LATM StreamMuxConfig".into());
        }
    }

    let mut frames = Vec::new();
    for _ in 0..config.num_sub_frames {
        if br.bits_left() < 8 {
            break;
        }
        let payload_len = if config.frame_length_type == 0 {
            let mut len = 0usize;
            loop {
                let tmp = br.read_bits(8).ok_or("EOF PayloadLengthInfo")? as usize;
                len += tmp;
                if tmp != 255 {
                    break;
                }
            }
            len
        } else {
            br.bits_left() / 8
        };

        if payload_len == 0 || br.bits_left() < payload_len * 8 {
            break;
        }
        let mut frame = Vec::with_capacity(payload_len);
        for _ in 0..payload_len {
            frame.push(br.read_bits(8).ok_or("EOF LATM payload")? as u8);
        }
        frames.push(frame);
    }

    if frames.is_empty() {
        return Err("No AAC subframes in LATM payload".into());
    }
    Ok((frames, cfg_changed))
}

/// A2DP AAC-LC LATM decoder powered by Symphonia with RFC 3016 AudioMuxElement demuxing.
pub struct AacDecoder {
    decoder: Option<Box<dyn Decoder>>,
    mux_cfg: LatmMuxConfig,
}

impl Default for AacDecoder {
    fn default() -> Self {
        Self::new(44100)
    }
}

impl AacDecoder {
    pub fn new(sample_rate: u32) -> Self {
        let mut mux_cfg = LatmMuxConfig::default();
        mux_cfg.sample_rate = sample_rate;
        let sr_idx: u16 = AAC_SAMPLE_RATES
            .iter()
            .position(|&r| r == sample_rate)
            .unwrap_or(4) as u16;
        let asc_u16 = (2u16 << 11) | (sr_idx << 7) | (2u16 << 3);
        mux_cfg.asc_bytes = asc_u16.to_be_bytes().to_vec();

        let decoder = Self::make_decoder(&mux_cfg);
        Self { decoder, mux_cfg }
    }

    fn make_decoder(cfg: &LatmMuxConfig) -> Option<Box<dyn Decoder>> {
        let mut params = CodecParameters::new();
        params
            .for_codec(CODEC_TYPE_AAC)
            .with_sample_rate(cfg.sample_rate)
            .with_extra_data(cfg.asc_bytes.clone().into_boxed_slice());
        symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .ok()
    }

    pub fn reset(&mut self) {
        self.mux_cfg = LatmMuxConfig::default();
        if let Some(ref mut dec) = self.decoder {
            dec.reset();
        }
    }

    pub fn decode_latm_payload(&mut self, payload: &[u8]) -> Result<(Vec<f32>, u32), String> {
        let (frames, cfg_changed) = parse_latm_audio_mux_element(payload, &mut self.mux_cfg)?;
        if cfg_changed || self.decoder.is_none() {
            self.decoder = Self::make_decoder(&self.mux_cfg);
        }
        let Some(ref mut dec) = self.decoder else {
            return Err("Symphonia AAC decoder unavailable".into());
        };

        let mut pcm_out = Vec::new();
        let mut out_rate = self.mux_cfg.sample_rate;
        for au in frames {
            let pkt = symphonia::core::formats::Packet::new_from_slice(0, 0, 0, &au);
            if let Ok(audio_buf) = dec.decode(&pkt) {
                let spec = *audio_buf.spec();
                out_rate = spec.rate;
                let ch_cnt = spec.channels.count();
                let mut sbuf = SampleBuffer::<f32>::new(audio_buf.capacity() as u64, spec);
                sbuf.copy_interleaved_ref(audio_buf);
                let samples = sbuf.samples();
                if ch_cnt == 1 {
                    for &s in samples {
                        pcm_out.push(s);
                        pcm_out.push(s);
                    }
                } else {
                    pcm_out.extend_from_slice(samples);
                }
            }
        }
        if pcm_out.is_empty() {
            return Err("AAC decode produced 0 samples".into());
        }
        Ok((pcm_out, out_rate))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_latm_mux_config_and_bit_shifted_aac_payload() {
        // Construct an unaligned AudioMuxElement with StreamMuxConfig:
        // useSameStreamMux=0 (1b), audioMuxVersion=0 (1b), allStreamsSameTimeFraming=1 (1b),
        // numSubFrames=0 (6b), numProgram=0 (4b), numLayer=0 (3b),
        // ASC: objType=2 (5b), srIdx=4 (4b -> 44100), ch=2 (4b), GA flags=000 (3b),
        // frameLengthType=0 (3b), latmBufferFullness=0xFF (8b), otherData=0 (1b), crc=0 (1b)
        // Total config bits = 40 bits (5 bytes!), then PayloadLengthInfo=3 (8b), payload=[0xDE, 0xAD, 0xBE]
        let mut pkt = Vec::new();
        // 40-bit header:
        // bit0:0 (useSame), bit1:0 (ver0), bit2:1 (allSame), bit3..8:000000 (subframes),
        // bit9..12:0000 (prog), bit13..15:000 (layer) -> byte0=0x20, byte1=0x00
        // bits16..31: ASC 0x1210 (obj=2, sr=4, ch=2, ga=0) -> byte2=0x12, byte3=0x10
        // bits32..34: flt=000, bits35..42: buf=0xFF, bit43: other=0, bit44: crc=0
        let bits: Vec<u8> = vec![
            0, 0, 1, 0, 0, 0, 0, 0, // 0x20
            0, 0, 0, 0, 0, 0, 0, 0, // 0x00
            0, 0, 0, 1, 0, 0, 1, 0, // 0x12
            0, 0, 0, 1, 0, 0, 0, 0, // 0x10
            0, 0, 0, 1, 1, 1, 1, 1, // flt=000 + top 5 of 0xFF
            1, 1, 1, 0, 0,          // low 3 of 0xFF + other=0 + crc=0 (45 bits total)
        ];
        let mut all_bits = bits;
        for byte_val in [3u8, 0xDE, 0xAD, 0xBE] {
            for b in (0..8).rev() {
                all_bits.push((byte_val >> b) & 1);
            }
        }
        while all_bits.len() % 8 != 0 {
            all_bits.push(0);
        }
        for chunk in all_bits.chunks(8) {
            let mut v = 0u8;
            for &b in chunk {
                v = (v << 1) | b;
            }
            pkt.push(v);
        }

        let mut cfg = LatmMuxConfig::default();
        let (frames, _) = parse_latm_audio_mux_element(&pkt, &mut cfg).expect("latm parse");
        assert_eq!(cfg.sample_rate, 44100);
        assert_eq!(cfg.channels, 2);
        assert_eq!(cfg.asc_bytes, vec![0x12, 0x10]);
        assert_eq!(frames, vec![vec![0xDE, 0xAD, 0xBE]]);
    }
}
