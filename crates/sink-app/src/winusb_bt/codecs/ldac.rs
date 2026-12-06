/// Sony LDAC A2DP decoder backed by MIT-licensed `libldacdec`.
/// Vendor ID: Sony 0x0000012D, Codec ID: 0x00AA.
use std::ffi::{c_int, c_void};

extern "C" {
    fn ldac_shim_new() -> *mut c_void;
    fn ldac_shim_reset(ctx: *mut c_void);
    fn ldac_shim_free(ctx: *mut c_void);
    fn ldac_shim_decode(
        ctx: *mut c_void,
        data: *const u8,
        data_len: c_int,
        pcm_out: *mut i16,
        out_frames: *mut c_int,
        out_rate: *mut c_int,
        out_channels: *mut c_int,
        out_used: *mut c_int,
    ) -> c_int;
}

pub struct LdacDecoder {
    ctx: *mut c_void,
    frag_buf: Vec<u8>,
    last_rate: u32,
}

unsafe impl Send for LdacDecoder {}

impl Drop for LdacDecoder {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe {
                ldac_shim_free(self.ctx);
            }
            self.ctx = std::ptr::null_mut();
        }
    }
}

impl Default for LdacDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl LdacDecoder {
    pub fn new() -> Self {
        let ctx = unsafe { ldac_shim_new() };
        Self {
            ctx,
            frag_buf: Vec::new(),
            last_rate: 96000,
        }
    }

    pub fn reset(&mut self) {
        self.frag_buf.clear();
        if !self.ctx.is_null() {
            unsafe {
                ldac_shim_reset(self.ctx);
            }
        }
    }

    /// Decode an A2DP LDAC RTP media payload (1-byte A2DP LDAC header + frame(s)/fragments)
    /// into interleaved stereo `f32` PCM and sample rate.
    pub fn decode_a2dp_payload(&mut self, media: &[u8]) -> (Vec<f32>, u32) {
        if self.ctx.is_null() || media.len() < 2 {
            return (Vec::new(), self.last_rate);
        }
        let hdr = media[0];
        let is_frag = (hdr & 0x80) != 0;
        let is_start = (hdr & 0x40) != 0;
        let is_last = (hdr & 0x20) != 0;

        if is_frag {
            if is_start {
                self.frag_buf.clear();
            }
            if self.frag_buf.len() + media.len() - 1 <= 4096 {
                self.frag_buf.extend_from_slice(&media[1..]);
            }
            if !is_last {
                return (Vec::new(), self.last_rate);
            }
            let assembled = std::mem::take(&mut self.frag_buf);
            return self.decode_frame_sequence(&assembled, 1);
        }

        self.frag_buf.clear();
        let num_frames = ((hdr & 0x0F) as usize).max(1);
        self.decode_frame_sequence(&media[1..], num_frames)
    }

    fn decode_frame_sequence(&mut self, data: &[u8], max_frames: usize) -> (Vec<f32>, u32) {
        let mut pos = 0usize;
        let mut pcm_f32 = Vec::new();
        let mut i16_buf = [0i16; 256 * 2];

        for _ in 0..max_frames {
            if pos + 4 > data.len() {
                break;
            }
            if data[pos] != 0xAA {
                if let Some(sync_off) = data[pos..].iter().position(|&b| b == 0xAA) {
                    pos += sync_off;
                    if pos + 4 > data.len() {
                        break;
                    }
                } else {
                    break;
                }
            }

            let mut frames: c_int = 0;
            let mut rate: c_int = 0;
            let mut chs: c_int = 0;
            let mut used: c_int = 0;
            let rc = unsafe {
                ldac_shim_decode(
                    self.ctx,
                    data[pos..].as_ptr(),
                    (data.len() - pos) as c_int,
                    i16_buf.as_mut_ptr(),
                    &mut frames,
                    &mut rate,
                    &mut chs,
                    &mut used,
                )
            };
            if rc != 0 || used <= 0 {
                break;
            }
            if rate > 0 {
                self.last_rate = rate as u32;
            }
            let nf = (frames as usize).min(256);
            let nc = if chs == 1 { 1 } else { 2 };
            let scale = 1.0f32 / 32768.0;
            if nc == 1 {
                for &s in &i16_buf[..nf] {
                    let v = (s as f32 * scale).clamp(-1.0, 1.0);
                    pcm_f32.push(v);
                    pcm_f32.push(v);
                }
            } else {
                for &s in &i16_buf[..nf * 2] {
                    pcm_f32.push((s as f32 * scale).clamp(-1.0, 1.0));
                }
            }
            pos += used as usize;
        }
        (pcm_f32, self.last_rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ldac_decoder_initializes_and_handles_empty_safely() {
        let mut dec = LdacDecoder::new();
        assert!(!dec.ctx.is_null());
        let (pcm, _sr) = dec.decode_a2dp_payload(&[]);
        assert!(pcm.is_empty());
        let (pcm2, _sr2) = dec.decode_a2dp_payload(&[0x01, 0x00, 0x00]);
        assert!(pcm2.is_empty());
    }
}
