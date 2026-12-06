/// Bit-exact aptX (Classic) and aptX HD 4-band QMF ADPCM decoders backed by libfreeaptx.
/// Vendor IDs: CSR/Qualcomm 0x004F (Codec 0x0001 = aptX), Qualcomm 0x00D7 (Codec 0x0024 = aptX HD).
use std::ffi::{c_int, c_void};

extern "C" {
    fn aptx_init(hd: c_int) -> *mut c_void;
    fn aptx_reset(ctx: *mut c_void);
    fn aptx_finish(ctx: *mut c_void);
    fn aptx_decode_sync(
        ctx: *mut c_void,
        input: *const u8,
        input_size: usize,
        output: *mut u8,
        output_size: usize,
        written: *mut usize,
        synced: *mut c_int,
        dropped: *mut usize,
    ) -> usize;
    #[cfg(test)]
    fn aptx_encode(
        ctx: *mut c_void,
        input: *const u8,
        input_size: usize,
        output: *mut u8,
        output_size: usize,
        written: *mut usize,
    ) -> usize;
    #[cfg(test)]
    fn aptx_encode_finish(
        ctx: *mut c_void,
        output: *mut u8,
        output_size: usize,
        written: *mut usize,
    ) -> c_int;
}

pub struct AptxDecoder {
    ctx: *mut c_void,
    hd: bool,
}

unsafe impl Send for AptxDecoder {}

impl Drop for AptxDecoder {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe {
                aptx_finish(self.ctx);
            }
            self.ctx = std::ptr::null_mut();
        }
    }
}

impl AptxDecoder {
    pub fn new(hd: bool) -> Self {
        let ctx = unsafe { aptx_init(if hd { 1 } else { 0 }) };
        Self { ctx, hd }
    }

    pub fn reset(&mut self) {
        if !self.ctx.is_null() {
            unsafe {
                aptx_reset(self.ctx);
            }
        }
    }

    /// Decode an A2DP aptX (classic) or aptX HD payload into interleaved f32 stereo PCM.
    /// `aptx_decode_sync` emits 24-bit signed little-endian L/R PCM triples (`LLLRRR`).
    #[allow(dead_code)]
    pub fn decode_payload(&mut self, payload: &[u8]) -> Vec<f32> {
        self.decode_payload_with_stats(payload).0
    }

    pub fn decode_payload_with_stats(&mut self, payload: &[u8]) -> (Vec<f32>, bool, usize) {
        if self.ctx.is_null() || payload.is_empty() {
            return (Vec::new(), false, 0);
        }
        let step = if self.hd { 6 } else { 4 };
        let chunks = (payload.len() / step) + 2;
        let out_cap = chunks * 24 + 24;
        let mut raw_pcm = vec![0u8; out_cap];
        let mut written: usize = 0;
        let mut synced: c_int = 0;
        let mut dropped: usize = 0;

        unsafe {
            let _ = aptx_decode_sync(
                self.ctx,
                payload.as_ptr(),
                payload.len(),
                raw_pcm.as_mut_ptr(),
                raw_pcm.len(),
                &mut written,
                &mut synced,
                &mut dropped,
            );
        }

        let valid_bytes = written.min(raw_pcm.len());
        let sample_count = valid_bytes / 3;
        let mut out = Vec::with_capacity(sample_count);
        let scale = 1.0f32 / 8_388_608.0;
        for s in raw_pcm[..sample_count * 3].chunks_exact(3) {
            let v = (s[0] as i32) | ((s[1] as i32) << 8) | ((s[2] as i8 as i32) << 16);
            out.push((v as f32 * scale).clamp(-1.0, 1.0));
        }
        (out, synced != 0, dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_test_sine(hd: bool, frames: usize) -> Vec<u8> {
        let mut pcm24 = Vec::with_capacity(frames * 6);
        for i in 0..frames {
            let phase = (i as f32) * 2.0 * std::f32::consts::PI * 440.0 / 48000.0;
            let val = (phase.sin() * 4_000_000.0) as i32;
            let bytes = [
                (val & 0xFF) as u8,
                ((val >> 8) & 0xFF) as u8,
                ((val >> 16) & 0xFF) as u8,
            ];
            pcm24.extend_from_slice(&bytes); // L
            pcm24.extend_from_slice(&bytes); // R
        }

        let ctx = unsafe { aptx_init(if hd { 1 } else { 0 }) };
        assert!(!ctx.is_null());
        let mut encoded = vec![0u8; (frames / 4 + 32) * 6];
        let mut written = 0usize;
        let mut pos = 0usize;
        unsafe {
            let _ = aptx_encode(
                ctx,
                pcm24.as_ptr(),
                pcm24.len(),
                encoded.as_mut_ptr(),
                encoded.len(),
                &mut written,
            );
            pos += written;
            let mut fin_written = 0usize;
            let _ = aptx_encode_finish(
                ctx,
                encoded.as_mut_ptr().add(pos),
                encoded.len() - pos,
                &mut fin_written,
            );
            pos += fin_written;
            aptx_finish(ctx);
        }
        encoded.truncate(pos);
        encoded
    }

    #[test]
    fn aptx_and_aptx_hd_round_trip_produce_audible_waveform() {
        for hd in [false, true] {
            let encoded = encode_test_sine(hd, 512);
            assert!(!encoded.is_empty());

            let mut dec = AptxDecoder::new(hd);
            let pcm = dec.decode_payload(&encoded);
            assert!(
                pcm.len() >= 800,
                "expected decoded stereo samples for hd={hd}, got {}",
                pcm.len()
            );
            let peak = pcm.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            assert!(
                peak > 0.25 && peak <= 1.0,
                "expected full-scale waveform peak for hd={hd}, got {peak}"
            );
        }
    }
}
