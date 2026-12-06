use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

const WAVE_FORMAT_PCM_TAG: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
// KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: 00000003-0000-0010-8000-00aa00389b71
const SUBTYPE_IEEE_FLOAT_DATA1: u32 = 0x0000_0003;
// Default normalized gain (-9 dB ~= 0.3548) to match typical Windows apps
static OUTPUT_GAIN_LINEAR_BITS: AtomicU32 = AtomicU32::new(0x3EB5_AA1C); // 0.3548134_f32.to_bits()

pub fn db_to_linear_gain(db: f32) -> f32 {
    10.0_f32.powf(db.clamp(-24.0, 6.0) / 20.0)
}

pub fn set_output_gain_db(db: f32) {
    OUTPUT_GAIN_LINEAR_BITS.store(db_to_linear_gain(db).to_bits(), Ordering::Relaxed);
}

pub fn output_gain_linear() -> f32 {
    f32::from_bits(OUTPUT_GAIN_LINEAR_BITS.load(Ordering::Relaxed))
}

pub struct WasapiPlayer {
    endpoint_id: String,
    audio_client: IAudioClient,
    render_client: IAudioRenderClient,
    mix_rate: u32,
    mix_channels: u16,
    bits_per_sample: u16,
    is_float: bool,
    buffer_frames: u32,
}

impl WasapiPlayer {
    pub fn default_endpoint_id() -> Option<String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            let id_pwstr = device.GetId().ok()?;
            let id = id_pwstr.to_string().ok();
            CoTaskMemFree(Some(id_pwstr.0 as *const _));
            id
        }
    }

    pub fn open_default() -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("IMMDeviceEnumerator failed: {e}"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("GetDefaultAudioEndpoint failed: {e}"))?;
            let endpoint_id = if let Ok(id_pwstr) = device.GetId() {
                let s = id_pwstr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id_pwstr.0 as *const _));
                s
            } else {
                String::new()
            };
            let audio_client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("IAudioClient activate failed: {e}"))?;

            let fmt_ptr = audio_client
                .GetMixFormat()
                .map_err(|e| format!("GetMixFormat failed: {e}"))?;
            let mix_rate = (*fmt_ptr).nSamplesPerSec;
            let mix_channels = (*fmt_ptr).nChannels;
            let bits_per_sample = (*fmt_ptr).wBitsPerSample;
            let fmt_tag = (*fmt_ptr).wFormatTag;
            let is_float = if fmt_tag == WAVE_FORMAT_IEEE_FLOAT_TAG {
                true
            } else if fmt_tag == WAVE_FORMAT_EXTENSIBLE_TAG {
                let ext = &*(fmt_ptr as *const WAVEFORMATEXTENSIBLE);
                ext.SubFormat.data1 == SUBTYPE_IEEE_FLOAT_DATA1 || bits_per_sample == 32
            } else if fmt_tag == WAVE_FORMAT_PCM_TAG {
                false
            } else {
                bits_per_sample == 32
            };

            if !((is_float && bits_per_sample == 32) || (!is_float && bits_per_sample == 16)) {
                CoTaskMemFree(Some(fmt_ptr as *const _));
                return Err(format!(
                    "Unsupported WASAPI mix format: {mix_rate}Hz {mix_channels}ch {bits_per_sample}-bit tag=0x{fmt_tag:04X} float={is_float}"
                ));
            }

            // 35ms low-latency shared-mode buffer (350_000 100-ns units)
            let hns_buffer = 350_000i64;
            audio_client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    0,
                    hns_buffer,
                    0,
                    fmt_ptr,
                    None,
                )
                .map_err(|e| {
                    CoTaskMemFree(Some(fmt_ptr as *const _));
                    format!("IAudioClient::Initialize failed: {e}")
                })?;
            CoTaskMemFree(Some(fmt_ptr as *const _));

            let buffer_frames = audio_client
                .GetBufferSize()
                .map_err(|e| format!("GetBufferSize failed: {e}"))?;
            let render_client: IAudioRenderClient = audio_client
                .GetService()
                .map_err(|e| format!("IAudioRenderClient failed: {e}"))?;
            audio_client
                .Start()
                .map_err(|e| format!("IAudioClient::Start failed: {e}"))?;

            Ok(Self {
                endpoint_id,
                audio_client,
                render_client,
                mix_rate,
                mix_channels,
                bits_per_sample,
                is_float,
                buffer_frames,
            })
        }
    }

    pub fn endpoint_id(&self) -> &str {
        &self.endpoint_id
    }

    pub fn reset_stream(&self) {
        unsafe {
            let _ = self.audio_client.Stop();
            let _ = self.audio_client.Reset();
            let _ = self.audio_client.Start();
        }
    }

    pub fn format_summary(&self) -> String {
        format!(
            "{}Hz {}ch {}-bit {}",
            self.mix_rate,
            self.mix_channels,
            self.bits_per_sample,
            if self.is_float { "float" } else { "pcm" }
        )
    }

    /// Returns `false` if the audio device was invalidated (e.g. Windows output switched)
    /// so the caller can seamlessly reopen `open_default()`.
    pub fn write_interleaved_stereo(&self, pcm_lr: &[f32], src_rate: u32) -> bool {
        if pcm_lr.is_empty() || src_rate == 0 {
            return true;
        }
        let resampled = resample_stereo(pcm_lr, src_rate, self.mix_rate);
        let frames_in = resampled.len() / 2;
        if frames_in == 0 {
            return true;
        }

        let mut offset = 0usize;
        let mut wait_retries = 0u32;
        while offset < frames_in {
            unsafe {
                let Ok(padding) = self.audio_client.GetCurrentPadding() else {
                    return false;
                };
                let avail = self.buffer_frames.saturating_sub(padding) as usize;
                if avail == 0 {
                    wait_retries += 1;
                    if wait_retries >= 15 {
                        // Drop tail rather than stalling the render thread indefinitely
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(4));
                    continue;
                }
                wait_retries = 0;
                let to_write = avail.min(frames_in - offset);
                let Ok(buf_ptr) = self.render_client.GetBuffer(to_write as u32) else {
                    return false;
                };
                let chs = self.mix_channels as usize;
                let gain = output_gain_linear();
                if self.is_float && self.bits_per_sample == 32 {
                    let dst = std::slice::from_raw_parts_mut(buf_ptr as *mut f32, to_write * chs);
                    for i in 0..to_write {
                        let l = (resampled[(offset + i) * 2] * gain).clamp(-1.0, 1.0);
                        let r = (resampled[(offset + i) * 2 + 1] * gain).clamp(-1.0, 1.0);
                        let base = i * chs;
                        if chs == 1 {
                            dst[base] = (l + r) * 0.5;
                        } else {
                            dst[base] = l;
                            dst[base + 1] = r;
                            for c in 2..chs {
                                dst[base + c] = 0.0;
                            }
                        }
                    }
                } else {
                    let dst = std::slice::from_raw_parts_mut(buf_ptr as *mut i16, to_write * chs);
                    for i in 0..to_write {
                        let l = ((resampled[(offset + i) * 2] * gain)
                            .clamp(-1.0, 1.0)
                            * 32767.0) as i16;
                        let r = ((resampled[(offset + i) * 2 + 1] * gain)
                            .clamp(-1.0, 1.0)
                            * 32767.0) as i16;
                        let base = i * chs;
                        if chs == 1 {
                            dst[base] = ((l as i32 + r as i32) / 2) as i16;
                        } else {
                            dst[base] = l;
                            dst[base + 1] = r;
                            for c in 2..chs {
                                dst[base + c] = 0;
                            }
                        }
                    }
                }
                if self.render_client.ReleaseBuffer(to_write as u32, 0).is_err() {
                    return false;
                }
                offset += to_write;
            }
        }
        true
    }
}

impl Drop for WasapiPlayer {
    fn drop(&mut self) {
        unsafe {
            let _ = self.audio_client.Stop();
        }
    }
}

enum AudioMsg {
    Samples(Vec<f32>, u32),
    Flush,
    Restart,
    Shutdown,
}

/// Non-blocking WASAPI render worker so USB ACL bulk reads never stall on WASAPI pacing.
pub struct AudioOutputWorker {
    tx: SyncSender<AudioMsg>,
    thread: Option<JoinHandle<()>>,
    initial_summary: Result<String, String>,
    dropped_frames: Arc<AtomicU64>,
}

impl AudioOutputWorker {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::sync_channel::<AudioMsg>(8);
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<String, String>>(1);
        let dropped_frames = Arc::new(AtomicU64::new(0));

        let thread = std::thread::Builder::new()
            .name("wasapi-render".into())
            .spawn(move || {
                let mut player = match WasapiPlayer::open_default() {
                    Ok(p) => {
                        let _ = init_tx.send(Ok(p.format_summary()));
                        Some(p)
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        None
                    }
                };
                let mut last_ep_check = Instant::now();

                loop {
                    match rx.recv_timeout(Duration::from_millis(120)) {
                        Ok(AudioMsg::Samples(pcm, rate)) => {
                            let ok = if let Some(ref p) = player {
                                p.write_interleaved_stereo(&pcm, rate)
                            } else {
                                false
                            };
                            if !ok {
                                drop(player.take());
                                if let Ok(p) = WasapiPlayer::open_default() {
                                    let _ = p.write_interleaved_stereo(&pcm, rate);
                                    player = Some(p);
                                }
                            }
                        }
                        Ok(AudioMsg::Flush) => {
                            while rx.try_recv().is_ok() {}
                            if let Some(ref p) = player {
                                p.reset_stream();
                            }
                        }
                        Ok(AudioMsg::Restart) => {
                            while rx.try_recv().is_ok() {}
                            drop(player.take());
                            player = WasapiPlayer::open_default().ok();
                        }
                        Ok(AudioMsg::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {}
                    }

                    if last_ep_check.elapsed() >= Duration::from_millis(450) {
                        last_ep_check = Instant::now();
                        if let Some(cur_ep) = WasapiPlayer::default_endpoint_id() {
                            let same = player
                                .as_ref()
                                .is_some_and(|p| p.endpoint_id() == cur_ep);
                            if !same {
                                drop(player.take());
                                player = WasapiPlayer::open_default().ok();
                            }
                        }
                    }
                }
            })
            .ok();

        let initial_summary = init_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| Err(String::from("WASAPI worker init timed out")));

        Self {
            tx,
            thread,
            initial_summary,
            dropped_frames,
        }
    }

    pub fn initial_status(&self) -> &Result<String, String> {
        &self.initial_summary
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped_frames.load(Ordering::Relaxed)
    }

    pub fn send_samples(&self, pcm_lr: Vec<f32>, src_rate: u32) {
        if pcm_lr.is_empty() || src_rate == 0 {
            return;
        }
        if self.tx.try_send(AudioMsg::Samples(pcm_lr, src_rate)).is_err() {
            self.dropped_frames.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn flush(&self) {
        let _ = self.tx.try_send(AudioMsg::Flush);
    }

    pub fn restart(&self) -> Result<String, String> {
        let _ = self.tx.send(AudioMsg::Restart);
        WasapiPlayer::open_default().map(|p| p.format_summary())
    }
}

impl Drop for AudioOutputWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(AudioMsg::Shutdown);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

fn resample_stereo(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if src_rate == dst_rate {
        return input.to_vec();
    }
    let src_frames = input.len() / 2;
    if src_frames < 2 {
        return input.to_vec();
    }
    let ratio = dst_rate as f64 / src_rate as f64;
    let dst_frames = ((src_frames as f64) * ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(dst_frames * 2);

    for i in 0..dst_frames {
        let pos = (i as f64) / ratio;
        let idx = (pos.floor() as usize).min(src_frames - 2);
        let frac = (pos - idx as f64) as f32;
        let l = input[idx * 2] * (1.0 - frac) + input[(idx + 1) * 2] * frac;
        let r = input[idx * 2 + 1] * (1.0 - frac) + input[(idx + 1) * 2 + 1] * frac;
        out.push(l);
        out.push(r);
    }
    out
}

#[allow(dead_code)]
fn _check_wave_fmt_size() -> usize {
    std::mem::size_of::<WAVEFORMATEX>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_to_linear_gain_clamps_and_converts() {
        assert!((db_to_linear_gain(-9.0) - 0.3548134).abs() < 1e-4);
        assert!((db_to_linear_gain(0.0) - 1.0).abs() < 1e-6);
        assert!((db_to_linear_gain(6.0) - 1.9952623).abs() < 1e-4);
        assert!((db_to_linear_gain(20.0) - db_to_linear_gain(6.0)).abs() < 1e-6);
        assert!((db_to_linear_gain(-50.0) - db_to_linear_gain(-24.0)).abs() < 1e-6);
    }
}
