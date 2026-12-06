/// Pure-Rust A2DP SBC frame decoder (A2DP Media Payload + SBC frame header + subband synthesis).
/// Handles mono, dual-channel, stereo, and joint-stereo SBC frames (4/8 subbands, 4/8/12/16 blocks).
pub struct SbcDecoder {
    v: [[f32; 160]; 2],
    offset: [usize; 2],
}

// 4-subband and 8-subband proto cosine matrices (A2DP Spec Appendix B)
#[rustfmt::skip]
const PROTO_4: [f32; 40] = [
    0.00000000e+00, 5.36548976e-04, 1.49188357e-03, 2.73370904e-03,
    3.83720193e-03, 3.89205149e-03, 1.86581691e-03,-3.06012286e-03,
   -1.09137620e-02,-2.04385087e-02,-2.88757392e-02,-3.21939290e-02,
   -2.58767811e-02,-6.13245186e-03, 2.88217274e-02, 7.76463494e-02,
    1.35593274e-01, 1.94987841e-01, 2.46636662e-01, 2.81828203e-01,
    2.94315332e-01, 2.81828203e-01, 2.46636662e-01, 1.94987841e-01,
    1.35593274e-01, 7.76463494e-02, 2.88217274e-02,-6.13245186e-03,
   -2.58767811e-02,-3.21939290e-02,-2.88757392e-02,-2.04385087e-02,
   -1.09137620e-02,-3.06012286e-03, 1.86581691e-03, 3.89205149e-03,
    3.83720193e-03, 2.73370904e-03, 1.49188357e-03, 5.36548976e-04,
];

#[rustfmt::skip]
const PROTO_8: [f32; 80] = [
    0.00000000e+00, 1.56575398e-04, 3.43256425e-04, 5.54620202e-04,
    8.23919506e-04, 1.13992507e-03, 1.47640169e-03, 1.78371725e-03,
    2.01182542e-03, 2.10371989e-03, 1.99454554e-03, 1.61656283e-03,
    9.02154502e-04,-1.78805361e-04,-1.64973098e-03,-3.49717454e-03,
   -5.65949473e-03,-8.02261478e-03,-1.04367912e-02,-1.27154150e-02,
   -1.46391445e-02,-1.59646393e-02,-1.64427920e-02,-1.58216310e-02,
   -1.38491080e-02,-1.02988839e-02,-5.00297546e-03, 2.13426204e-03,
    1.11127027e-02, 2.17737844e-02, 3.38219239e-02, 4.68203216e-02,
    6.02268773e-02, 7.34224937e-02, 8.57526165e-02, 9.65597754e-02,
    1.05224169e-01, 1.11205456e-01, 1.14076850e-01, 1.13554730e-01,
    1.09523989e-01, 1.02039660e-01, 9.13191940e-02, 7.77203121e-02,
    6.17149496e-02, 4.38547842e-02, 2.47301982e-02, 4.94883610e-03,
   -1.48324964e-02,-3.39418805e-02,-5.17439040e-02,-6.76620280e-02,
   -8.11887439e-02,-9.19046840e-02,-9.94847762e-02,-1.03703940e-01,
   -1.04437400e-01,-1.01658240e-01,-9.54354710e-02,-8.59283710e-02,
   -7.33875620e-02,-5.81417480e-02,-4.05900890e-02,-2.11898700e-02,
   -4.53939390e-04, 2.10306910e-02, 4.25358690e-02, 6.32668140e-02,
    8.24148290e-02, 9.91825980e-02, 1.12826840e-01, 1.22706090e-01,
    1.28327610e-01, 1.29384840e-01, 1.25777460e-01, 1.17615800e-01,
    1.05212180e-01, 8.90619860e-02, 6.98229740e-02, 4.82867870e-02,
];

const OFFSET_4: [[i32; 4]; 4] = [
    [-1, 0, 0, 0],
    [-2, 0, 0, 1],
    [-2, 0, 0, 1],
    [-2, 0, 0, 1],
];

const OFFSET_8: [[i32; 8]; 4] = [
    [-2, 0, 0, 0, 0, 0, 0, 1],
    [-3, 0, 0, 0, 0, 0, 1, 2],
    [-4, 0, 0, 0, 0, 0, 1, 2],
    [-4, 0, 0, 0, 0, 0, 1, 2],
];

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
        if self.bit_pos + n > self.data.len() * 8 {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..n {
            let byte = self.data[self.bit_pos / 8];
            let bit = (byte >> (7 - (self.bit_pos % 8))) & 1;
            val = (val << 1) | (bit as u32);
            self.bit_pos += 1;
        }
        Some(val)
    }

    fn align_byte(&mut self) {
        let rem = self.bit_pos % 8;
        if rem != 0 {
            self.bit_pos += 8 - rem;
        }
    }
}

impl Default for SbcDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl SbcDecoder {
    pub fn new() -> Self {
        Self {
            v: [[0.0; 160]; 2],
            offset: [0; 2],
        }
    }

    pub fn reset(&mut self) {
        self.v = [[0.0; 160]; 2];
        self.offset = [0; 2];
    }

    /// Decode an A2DP media payload (1-byte A2DP SBC header + 1..N SBC frames) into interleaved f32 stereo PCM + sample rate.
    pub fn decode_a2dp_payload(&mut self, payload: &[u8]) -> Result<(Vec<f32>, u32), String> {
        if payload.len() < 5 {
            return Err("SBC payload too short".into());
        }
        let num_frames = (payload[0] & 0x0F) as usize;
        let mut pos = 1usize;
        let mut pcm = Vec::new();
        let mut sample_rate = 44100u32;

        for _ in 0..num_frames {
            if pos >= payload.len() {
                break;
            }
            let (frame_pcm, sr, consumed) = self.decode_frame(&payload[pos..])?;
            sample_rate = sr;
            pcm.extend_from_slice(&frame_pcm);
            pos += consumed;
        }
        if pcm.is_empty() && payload.get(1) == Some(&0x9C) {
            let (frame_pcm, sr, _) = self.decode_frame(&payload[1..])?;
            sample_rate = sr;
            pcm.extend_from_slice(&frame_pcm);
        }
        Ok((pcm, sample_rate))
    }

    pub fn decode_frame(&mut self, data: &[u8]) -> Result<(Vec<f32>, u32, usize), String> {
        if data.len() < 4 || data[0] != 0x9C {
            return Err("Invalid SBC syncword".into());
        }
        let b1 = data[1];
        let sr_idx = ((b1 >> 6) & 0x03) as usize;
        let sample_rate = [16000, 32000, 44100, 48000][sr_idx];
        let blocks = [4usize, 8, 12, 16][((b1 >> 4) & 0x03) as usize];
        let mode = (b1 >> 2) & 0x03; // 0=Mono, 1=Dual, 2=Stereo, 3=JointStereo
        let channels = if mode == 0 { 1usize } else { 2usize };
        let alloc_snr = (b1 >> 1) & 0x01 == 1;
        let subbands = if (b1 & 0x01) == 1 { 8usize } else { 4usize };
        let bitpool = data[2] as usize;
        // data[3] is CRC

        let mut br = BitReader::new(&data[4..]);
        let mut join = [false; 8];
        if mode == 3 {
            for j in 0..(subbands - 1) {
                join[j] = br.read_bits(1).ok_or("EOF join")? == 1;
            }
            let _ = br.read_bits(1).ok_or("EOF join pad")?;
        }

        let mut scale_factor = [[0u32; 8]; 2];
        for ch in 0..channels {
            for sb in 0..subbands {
                scale_factor[ch][sb] = br.read_bits(4).ok_or("EOF sf")?;
            }
        }

        let bits = compute_bits(
            mode,
            channels,
            subbands,
            bitpool,
            alloc_snr,
            sr_idx,
            &scale_factor,
        );

        let mut sb_samples = [[[0.0f32; 8]; 16]; 2];
        for blk in 0..blocks {
            for ch in 0..channels {
                for sb in 0..subbands {
                    let n = bits[ch][sb];
                    if n > 0 {
                        let raw = br.read_bits(n).ok_or("EOF sample")?;
                        let levels = (1u32 << n) - 1;
                        let sf = (1u32 << (scale_factor[ch][sb] + 1)) as f32;
                        let norm = ((raw as f32 * 2.0 + 1.0) / levels as f32) - 1.0;
                        sb_samples[ch][blk][sb] = norm * sf / 32768.0;
                    }
                }
            }
        }

        if mode == 3 {
            for blk in 0..blocks {
                for sb in 0..subbands {
                    if join[sb] {
                        let l_plus_r = sb_samples[0][blk][sb];
                        let l_minus_r = sb_samples[1][blk][sb];
                        sb_samples[0][blk][sb] = l_plus_r + l_minus_r;
                        sb_samples[1][blk][sb] = l_plus_r - l_minus_r;
                    }
                }
            }
        }

        br.align_byte();
        let consumed = 4 + (br.bit_pos / 8);

        let mut out = Vec::with_capacity(blocks * subbands * 2);
        let mut ch_pcm = [vec![0.0f32; blocks * subbands], vec![0.0f32; blocks * subbands]];
        for ch in 0..channels {
            for blk in 0..blocks {
                let slice = self.synthesize(ch, subbands, &sb_samples[ch][blk][..subbands]);
                ch_pcm[ch][blk * subbands..(blk + 1) * subbands].copy_from_slice(&slice);
            }
        }
        for i in 0..(blocks * subbands) {
            let l = ch_pcm[0][i].clamp(-1.0, 1.0);
            let r = if channels == 1 { l } else { ch_pcm[1][i].clamp(-1.0, 1.0) };
            out.push(l);
            out.push(r);
        }

        Ok((out, sample_rate, consumed))
    }

    fn synthesize(&mut self, ch: usize, subbands: usize, samples: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0f32; subbands];
        let v_len = subbands * 20;
        let off = (self.offset[ch] + v_len - subbands * 2) % v_len;
        self.offset[ch] = off;

        let m = subbands * 2;
        let half_sb = (subbands / 2) as f32;
        for k in 0..m {
            let mut sum = 0.0f32;
            let factor = std::f32::consts::PI * ((k as f32) + half_sb) / (subbands as f32);
            for i in 0..subbands {
                let c = (((i as f32) + 0.5) * factor).cos();
                sum += samples[i] * c;
            }
            self.v[ch][(off + k) % v_len] = sum;
        }

        let proto = if subbands == 4 { &PROTO_4[..] } else { &PROTO_8[..] };
        for i in 0..subbands {
            let mut acc = 0.0f32;
            for j in 0..10 {
                let idx_in_v = if j % 2 == 0 {
                    off + j * m + i
                } else {
                    off + j * m + subbands + i
                };
                acc += self.v[ch][idx_in_v % v_len] * proto[j * subbands + i] * (subbands as f32);
            }
            out[i] = acc;
        }
        out
    }
}

fn compute_bits(
    mode: u8,
    channels: usize,
    subbands: usize,
    bitpool: usize,
    alloc_snr: bool,
    sr_idx: usize,
    sf: &[[u32; 8]; 2],
) -> [[usize; 8]; 2] {
    let mut bitneed = [[0i32; 8]; 2];
    let mut max_bitneed = 0i32;

    for ch in 0..channels {
        for sb in 0..subbands {
            let val = if alloc_snr {
                sf[ch][sb] as i32
            } else if sf[ch][sb] == 0 {
                -5
            } else {
                let off = if subbands == 4 {
                    OFFSET_4[sr_idx][sb]
                } else {
                    OFFSET_8[sr_idx][sb]
                };
                let loudness = sf[ch][sb] as i32 - off;
                if loudness > 0 {
                    loudness / 2
                } else {
                    loudness
                }
            };
            bitneed[ch][sb] = val;
            if val > max_bitneed {
                max_bitneed = val;
            }
        }
    }

    let mut bits = [[0usize; 8]; 2];
    let loops = if mode == 1 { 2 } else { 1 };
    let pool_per_loop = if mode == 1 { bitpool } else { bitpool };

    for loop_ch in 0..loops {
        let ch_start = loop_ch;
        let ch_end = if mode == 1 { loop_ch + 1 } else { channels };
        let mut bitcount = 0usize;
        let mut slicecount = 0usize;
        let mut bitslice = max_bitneed + 1;

        loop {
            bitslice -= 1;
            bitcount += slicecount;
            slicecount = 0;
            for ch in ch_start..ch_end {
                for sb in 0..subbands {
                    let bn = bitneed[ch][sb];
                    if bn > bitslice + 1 && bn < bitslice + 16 {
                        slicecount += 1;
                    } else if bn == bitslice + 1 {
                        slicecount += 2;
                    }
                }
            }
            if bitcount + slicecount > pool_per_loop || bitslice <= -16 {
                break;
            }
        }

        for ch in ch_start..ch_end {
            for sb in 0..subbands {
                let bn = bitneed[ch][sb];
                if bn < bitslice + 2 {
                    bits[ch][sb] = 0;
                } else {
                    bits[ch][sb] = ((bn - bitslice) as usize).min(16);
                }
            }
        }

        let mut remaining = pool_per_loop.saturating_sub(bitcount);
        for ch in ch_start..ch_end {
            for sb in 0..subbands {
                if remaining == 0 {
                    break;
                }
                if bits[ch][sb] >= 2 && bits[ch][sb] < 16 {
                    bits[ch][sb] += 1;
                    remaining -= 1;
                } else if bitneed[ch][sb] == bitslice + 1 && remaining >= 2 {
                    bits[ch][sb] = 2;
                    remaining -= 2;
                }
            }
        }
    }

    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sbc_decodes_valid_silent_frame() {
        // Minimal valid 44.1kHz, 4 blocks, Mono, SNR, 4 subbands, bitpool 16 frame
        let mut dec = SbcDecoder::new();
        let mut frame = vec![0x9C, 0x82, 16, 0x00];
        frame.extend_from_slice(&[0u8; 24]);
        let (pcm, sr, consumed) = dec.decode_frame(&frame).expect("decode");
        assert_eq!(sr, 44100);
        assert_eq!(pcm.len(), 4 * 4 * 2);
        assert!(consumed >= 4);
    }
}
