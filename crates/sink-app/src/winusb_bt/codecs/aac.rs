use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_AAC};

/// A2DP AAC-LC LATM/raw frame decoder powered by Symphonia.
pub struct AacDecoder {
    decoder: Option<Box<dyn Decoder>>,
    sample_rate: u32,
}

impl Default for AacDecoder {
    fn default() -> Self {
        Self::new(44100)
    }
}

impl AacDecoder {
    pub fn new(sample_rate: u32) -> Self {
        let mut params = CodecParameters::new();
        params
            .for_codec(CODEC_TYPE_AAC)
            .with_sample_rate(sample_rate);
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .ok();
        Self {
            decoder,
            sample_rate,
        }
    }

    pub fn reset(&mut self) {
        if let Some(ref mut dec) = self.decoder {
            dec.reset();
        }
    }

    pub fn decode_latm_payload(&mut self, payload: &[u8]) -> Result<(Vec<f32>, u32), String> {
        let Some(ref mut dec) = self.decoder else {
            return Err("Symphonia AAC decoder unavailable".into());
        };
        // Strip minimal AudioMuxElement / LATM header if present (0x56 0xE0 LOAS sync)
        let raw_au = if payload.len() > 6 && payload[0] == 0x56 && (payload[1] & 0xE0) == 0xE0 {
            &payload[3..]
        } else {
            payload
        };

        let pkt = symphonia::core::formats::Packet::new_from_slice(0, 0, 0, raw_au);
        match dec.decode(&pkt) {
            Ok(audio_buf) => {
                let spec = *audio_buf.spec();
                self.sample_rate = spec.rate;
                let mut sbuf = SampleBuffer::<f32>::new(audio_buf.capacity() as u64, spec);
                sbuf.copy_interleaved_ref(audio_buf);
                Ok((sbuf.samples().to_vec(), spec.rate))
            }
            Err(e) => Err(format!("AAC decode error: {e}")),
        }
    }
}
