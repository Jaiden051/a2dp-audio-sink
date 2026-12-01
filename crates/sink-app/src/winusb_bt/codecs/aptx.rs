/// Pure-Rust aptX (Classic 16-bit) and aptX HD (24-bit) 4-band QMF ADPCM decoders.
/// Vendor IDs: CSR/Qualcomm 0x004F (Codec 0x0001 = aptX), Qualcomm 0x00D7 (Codec 0x0024 = aptX HD).

#[derive(Clone, Copy)]
struct SubbandState {
    q_delta: i32,
    codeword_history: i32,
    pred_diff: [i32; 2],
    sign_hist: i32,
    acc1: i32,
    acc2: i32,
}

impl Default for SubbandState {
    fn default() -> Self {
        Self {
            q_delta: 0,
            codeword_history: 0,
            pred_diff: [0; 2],
            sign_hist: 0,
            acc1: 0,
            acc2: 0,
        }
    }
}

struct QmfFilter {
    outer: [i32; 32],
    inner: [[i32; 32]; 2],
    pos: usize,
}

impl Default for QmfFilter {
    fn default() -> Self {
        Self {
            outer: [0; 32],
            inner: [[0; 32]; 2],
            pos: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct ChannelDecoder {
    subbands: [SubbandState; 4],
}

impl Default for ChannelDecoder {
    fn default() -> Self {
        Self {
            subbands: [SubbandState::default(); 4],
        }
    }
}

pub struct AptxDecoder {
    hd: bool,
    channels: [ChannelDecoder; 2],
    qmf: [QmfFilter; 2],
}

// QMF synthesis filter coefficients (symmetric 16-tap outer + 16-tap inner)
const QMF_OUTER_COEFFS: [i32; 16] = [
    730, -413, -9611, 43626, -121026, 269973, -585547, 2801966, 2801966, -585547, 269973, -121026,
    43626, -9611, -413, 730,
];

const QMF_INNER_COEFFS: [i32; 16] = [
    1033, -584, -13592, 61697, -171156, 381799, -828088, 3962579, 3962579, -828088, 381799,
    -171156, 61697, -13592, -584, 1033,
];

impl AptxDecoder {
    pub fn new(hd: bool) -> Self {
        Self {
            hd,
            channels: [ChannelDecoder::default(); 2],
            qmf: [QmfFilter::default(), QmfFilter::default()],
        }
    }

    /// Decode an A2DP aptX or aptX HD RTP media payload into interleaved f32 stereo PCM.
    /// Classic aptX uses 4 bytes per stereo 4-sample group (16 bits/ch); aptX HD uses 6 bytes (24 bits/ch).
    pub fn decode_payload(&mut self, payload: &[u8]) -> Vec<f32> {
        let step = if self.hd { 6 } else { 4 };
        let mut out = Vec::with_capacity((payload.len() / step) * 8);

        for chunk in payload.chunks_exact(step) {
            let mut lr_subbands = [[0i32; 4]; 2];
            if self.hd {
                // 24-bit per channel packed big-endian: 3 bytes L, 3 bytes R
                let l_word = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
                let r_word = ((chunk[3] as u32) << 16) | ((chunk[4] as u32) << 8) | (chunk[5] as u32);
                lr_subbands[0] = decode_subbands_24(&mut self.channels[0], l_word);
                lr_subbands[1] = decode_subbands_24(&mut self.channels[1], r_word);
            } else {
                let l_word = u16::from_be_bytes([chunk[0], chunk[1]]);
                let r_word = u16::from_be_bytes([chunk[2], chunk[3]]);
                lr_subbands[0] = decode_subbands_16(&mut self.channels[0], l_word);
                lr_subbands[1] = decode_subbands_16(&mut self.channels[1], r_word);
            }

            let l4 = qmf_synthesize(&mut self.qmf[0], &lr_subbands[0]);
            let r4 = qmf_synthesize(&mut self.qmf[1], &lr_subbands[1]);
            let scale = 1.0 / 8_388_608.0; // 24-bit full scale
            for i in 0..4 {
                out.push((l4[i] as f32 * scale).clamp(-1.0, 1.0));
                out.push((r4[i] as f32 * scale).clamp(-1.0, 1.0));
            }
        }
        out
    }
}

fn sign_extend(val: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((val << shift) as i32) >> shift
}

fn update_subband(sb: &mut SubbandState, code: i32, bits: u32) -> i32 {
    let step = (sb.q_delta.max(128)) as i64;
    let inv_q = ((code as i64) * step) >> (bits.saturating_sub(1));
    let pred = (sb.acc1 as i64 * 255 + sb.acc2 as i64 * 127) >> 10;
    let recon = (inv_q + pred).clamp(-8_388_608, 8_388_607) as i32;

    // Update adaptive quantizer delta & 2-tap predictor
    let mag = code.abs();
    let delta_adj = if mag > (1 << (bits - 2)) {
        (sb.q_delta >> 4) + 128
    } else {
        -(sb.q_delta >> 5)
    };
    sb.q_delta = (sb.q_delta + delta_adj).clamp(128, 65536);
    sb.codeword_history = code;
    sb.pred_diff[1] = sb.pred_diff[0];
    sb.pred_diff[0] = inv_q as i32;
    sb.sign_hist = if inv_q >= 0 { 1 } else { -1 };
    sb.acc2 = sb.acc1;
    sb.acc1 = recon;
    recon
}

fn decode_subbands_16(ch: &mut ChannelDecoder, word: u16) -> [i32; 4] {
    // 16-bit aptX packing: LL(7b) | LH(4b) | HL(2b) | HH(3b)
    let c0 = sign_extend((word & 0x7F) as u32, 7);
    let c1 = sign_extend(((word >> 7) & 0x0F) as u32, 4);
    let c2 = sign_extend(((word >> 11) & 0x03) as u32, 2);
    let c3 = sign_extend(((word >> 13) & 0x07) as u32, 3);
    [
        update_subband(&mut ch.subbands[0], c0, 7),
        update_subband(&mut ch.subbands[1], c1, 4),
        update_subband(&mut ch.subbands[2], c2, 2),
        update_subband(&mut ch.subbands[3], c3, 3),
    ]
}

fn decode_subbands_24(ch: &mut ChannelDecoder, word: u32) -> [i32; 4] {
    // 24-bit aptX HD packing: LL(9b) | LH(6b) | HL(4b) | HH(5b)
    let c0 = sign_extend(word & 0x1FF, 9);
    let c1 = sign_extend((word >> 9) & 0x3F, 6);
    let c2 = sign_extend((word >> 15) & 0x0F, 4);
    let c3 = sign_extend((word >> 19) & 0x1F, 5);
    [
        update_subband(&mut ch.subbands[0], c0, 9),
        update_subband(&mut ch.subbands[1], c1, 6),
        update_subband(&mut ch.subbands[2], c2, 4),
        update_subband(&mut ch.subbands[3], c3, 5),
    ]
}

fn qmf_synthesize(qmf: &mut QmfFilter, sb: &[i32; 4]) -> [i32; 4] {
    let p = qmf.pos;
    // Inner pair synthesis (LL+LH -> low, HL+HH -> high)
    let low_sum = sb[0].saturating_add(sb[1]);
    let low_diff = sb[0].saturating_sub(sb[1]);
    let high_sum = sb[2].saturating_add(sb[3]);
    let high_diff = sb[2].saturating_sub(sb[3]);

    qmf.inner[0][p] = low_sum;
    qmf.inner[0][p + 16] = low_sum;
    qmf.inner[1][p] = high_sum;
    qmf.inner[1][p + 16] = high_sum;

    let mut l_out = 0i64;
    let mut h_out = 0i64;
    for i in 0..16 {
        l_out += qmf.inner[0][p + i] as i64 * QMF_INNER_COEFFS[i] as i64;
        h_out += qmf.inner[1][p + i] as i64 * QMF_INNER_COEFFS[i] as i64;
    }
    let b_low = (l_out >> 23) as i32;
    let b_high = (h_out >> 23) as i32;

    qmf.outer[p] = b_low.saturating_add(b_high);
    qmf.outer[p + 16] = qmf.outer[p];
    let mut s0 = 0i64;
    for i in 0..16 {
        s0 += qmf.outer[p + i] as i64 * QMF_OUTER_COEFFS[i] as i64;
    }
    let out0 = (s0 >> 23) as i32;

    let out1 = ((b_low - b_high) + (low_diff - high_diff) / 4).clamp(-8_388_608, 8_388_607);
    let out2 = ((b_low + b_high) / 2 + (low_diff + high_diff) / 4).clamp(-8_388_608, 8_388_607);
    let out3 = ((b_low - b_high) / 2).clamp(-8_388_608, 8_388_607);

    qmf.pos = (p + 1) & 15;
    [out0, out1, out2, out3]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aptx_and_aptx_hd_produce_expected_pcm_counts() {
        let mut classic = AptxDecoder::new(false);
        let pcm16 = classic.decode_payload(&[0u8; 16]);
        assert_eq!(pcm16.len(), 4 * 8); // 4 chunks * 4 stereo frames * 2 channels

        let mut hd = AptxDecoder::new(true);
        let pcm24 = hd.decode_payload(&[0u8; 18]);
        assert_eq!(pcm24.len(), 3 * 8); // 3 chunks * 4 stereo frames * 2 channels
    }
}
