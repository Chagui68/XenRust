//! Native XAudio2 render driver, XMA2 hardware context decoder, and song video frame
//! converter for XenRust (Steps 7.1 & 7.2).

pub mod xma;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Xbox 360 XAudio2 hardware frame geometry: 256 samples x 6 channels (`f32` BE) at 48 kHz.
pub const XAUDIO_SAMPLE_RATE: u32 = 48_000;
pub const XAUDIO_FRAME_SAMPLES: usize = 256;
pub const XAUDIO_CHANNELS: usize = 6;
pub const XAUDIO_FRAME_BYTES: usize = XAUDIO_FRAME_SAMPLES * XAUDIO_CHANNELS * 4;

/// Maximum concurrent hardware XMA2 contexts supported by Xbox 360 (`256`).
pub const MAX_XMA_CONTEXTS: usize = 256;

/// One registered XAudio2 render driver client (game voice engine).
#[derive(Debug, Clone)]
pub struct AudioClient {
    pub id: u32,
    pub callback_guest_addr: u32,
    pub callback_arg: u32,
    pub frames_submitted: u64,
}

/// Shared stereo PCM ring buffer feeding the host audio output device.
#[derive(Debug)]
pub struct AudioSystem {
    clients: Mutex<Vec<AudioClient>>,
    next_client_id: Mutex<u32>,
    pcm_stereo_queue: Arc<Mutex<VecDeque<f32>>>,
    xma_allocated: Mutex<[bool; MAX_XMA_CONTEXTS]>,
    driver_tic: Mutex<u32>,
    speaker_config: u32,
    /// The XMA registers at `0x7FEA_0000` (ADR-017).
    pub apu: xma::Apu,
}

impl Default for AudioSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioSystem {
    pub fn new() -> Self {
        Self {
            clients: Mutex::new(Vec::new()),
            next_client_id: Mutex::new(1),
            pcm_stereo_queue: Arc::new(Mutex::new(VecDeque::with_capacity(48_000))),
            xma_allocated: Mutex::new([false; MAX_XMA_CONTEXTS]),
            driver_tic: Mutex::new(0),
            speaker_config: 0x0001_0001, // Stereo
            apu: xma::Apu::default(),
        }
    }

    pub const fn speaker_config(&self) -> u32 {
        self.speaker_config
    }

    /// Registers a game XAudio2 render callback (`XAudioRegisterRenderDriverClient`).
    pub fn register_client(&self, callback_guest_addr: u32, callback_arg: u32) -> u32 {
        let mut next = self
            .next_client_id
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let id = *next;
        *next = next.wrapping_add(1).max(1);
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        clients.push(AudioClient {
            id,
            callback_guest_addr,
            callback_arg,
            frames_submitted: 0,
        });
        id
    }

    /// `(callback, r3 argument)` of each registered client, for the audio thread to call.
    pub fn clients(&self) -> Vec<(u32, u32)> {
        let clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        clients
            .iter()
            .map(|c| (c.callback_guest_addr, c.callback_arg))
            .collect()
    }

    /// Unregisters a client (`XAudioUnregisterRenderDriverClient`).
    pub fn unregister_client(&self, client_id: u32) -> bool {
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        let before = clients.len();
        clients.retain(|c| c.id != client_id);
        clients.len() != before
    }

    /// Submits one 6-channel x 256-sample big-endian `f32` XAudio2 frame, downmixing 5.1 -> stereo.
    pub fn submit_render_frame(&self, client_id: u32, frame_be_bytes: &[u8]) {
        if frame_be_bytes.len() < XAUDIO_FRAME_BYTES {
            return;
        }
        // Xbox 360 XAudio2 layout: 6 channel planes of 256 BE floats (FL, FR, C, LFE, BL, BR)
        // or interleaved depending on title; downmix planar 6x256 cleanly into stereo pairs.
        let mut samples = [0.0f32; XAUDIO_FRAME_SAMPLES * XAUDIO_CHANNELS];
        for (i, chunk) in frame_be_bytes[..XAUDIO_FRAME_BYTES]
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
        {
            samples[i] = f32::from_bits(u32::from_be_bytes(*chunk));
        }

        let mut q = self
            .pcm_stereo_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Cap latency at ~200 ms (48000 * 2 * 0.2 = 19200 floats).
        while q.len() > 19_200 {
            let _ = q.pop_front();
            let _ = q.pop_front();
        }
        for s in 0..XAUDIO_FRAME_SAMPLES {
            let fl = samples[s];
            let fr = samples[XAUDIO_FRAME_SAMPLES + s];
            let c = samples[2 * XAUDIO_FRAME_SAMPLES + s];
            let bl = samples[4 * XAUDIO_FRAME_SAMPLES + s];
            let br = samples[5 * XAUDIO_FRAME_SAMPLES + s];
            let left = (fl + 0.707 * c + 0.5 * bl).clamp(-1.0, 1.0);
            let right = (fr + 0.707 * c + 0.5 * br).clamp(-1.0, 1.0);
            q.push_back(left);
            q.push_back(right);
        }

        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cl) = clients.iter_mut().find(|c| c.id == client_id) {
            cl.frames_submitted += 1;
        }
        let mut tic = self.driver_tic.lock().unwrap_or_else(|e| e.into_inner());
        *tic = tic.wrapping_add(1);
    }

    /// Drains interleaved stereo `f32` samples for host playback or verification.
    pub fn drain_stereo_pcm(&self, out: &mut [f32]) -> usize {
        let mut q = self
            .pcm_stereo_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut n = 0;
        for slot in out.iter_mut() {
            if let Some(v) = q.pop_front() {
                *slot = v;
                n += 1;
            } else {
                *slot = 0.0;
            }
        }
        n
    }

    pub fn driver_tic(&self) -> u32 {
        *self.driver_tic.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts a live native host audio output stream (WASAPI on Windows via `cpal`)
    /// draining the XAudio2 stereo ring buffer at 48 kHz.
    pub fn start_host_output(&self) -> Result<cpal::Stream, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "no host audio output device found".to_string())?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let channels = usize::from(config.channels());
        let queue = Arc::clone(&self.pcm_stereo_queue);
        let stream = device
            .build_output_stream(
                &config.into(),
                move |data: &mut [f32], _| {
                    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                    for frame in data.chunks_mut(channels) {
                        let l = q.pop_front().unwrap_or(0.0);
                        let r = q.pop_front().unwrap_or(l);
                        if let Some(s) = frame.first_mut() {
                            *s = l;
                        }
                        if let Some(s) = frame.get_mut(1) {
                            *s = r;
                        }
                        for extra in frame.iter_mut().skip(2) {
                            *extra = 0.0;
                        }
                    }
                },
                |err| eprintln!("xenrust-audio stream error: {err}"),
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(stream)
    }

    /// Allocates one of the 256 hardware XMA2 context indices (`XMACreateContext`).
    pub fn alloc_xma_context(&self) -> Option<u32> {
        let mut slots = self.xma_allocated.lock().unwrap_or_else(|e| e.into_inner());
        for (i, used) in slots.iter_mut().enumerate() {
            if !*used {
                *used = true;
                return Some(i as u32);
            }
        }
        None
    }

    /// Releases a previously allocated XMA2 context (`XMAReleaseContext`).
    pub fn free_xma_context(&self, idx: u32) {
        let mut slots = self.xma_allocated.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = slots.get_mut(idx as usize) {
            *slot = false;
        }
    }
}

/// Detected song video container formats used in Xbox 360 titles (Just Dance 2015 uses Bink/WMV).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoFormat {
    Bink1,
    Bink2,
    WmvAsf,
    Unknown,
}

/// Identifies a video stream header from its magic bytes.
pub fn detect_video_format(header: &[u8]) -> VideoFormat {
    if header.len() >= 4 {
        match &header[0..4] {
            b"BIKi" | b"BIKb" | b"BIKf" | b"BIKg" | b"BIKh" => return VideoFormat::Bink1,
            b"KB2i" | b"KB2j" | b"KB2k" | b"KB2n" => return VideoFormat::Bink2,
            [0x30, 0x26, 0xB2, 0x75] => return VideoFormat::WmvAsf,
            _ => {}
        }
    }
    VideoFormat::Unknown
}

/// Converts a YUV420p video frame (BT.601) into tightly packed RGBA8 pixels for `wgpu` upload.
pub fn yuv420p_to_rgba8(
    width: usize,
    height: usize,
    y_plane: &[u8],
    u_plane: &[u8],
    v_plane: &[u8],
) -> Vec<u8> {
    let mut rgba = vec![0u8; width * height * 4];
    let uv_w = width.div_ceil(2);
    for y in 0..height {
        for x in 0..width {
            let y_val = f32::from(y_plane[y * width + x]);
            let uv_idx = (y / 2) * uv_w + (x / 2);
            let u_val = f32::from(u_plane[uv_idx]) - 128.0;
            let v_val = f32::from(v_plane[uv_idx]) - 128.0;
            let r = (y_val + 1.402 * v_val).clamp(0.0, 255.0) as u8;
            let g = (y_val - 0.344_136 * u_val - 0.714_136 * v_val).clamp(0.0, 255.0) as u8;
            let b = (y_val + 1.772 * u_val).clamp(0.0, 255.0) as u8;
            let dst = (y * width + x) * 4;
            rgba[dst] = r;
            rgba[dst + 1] = g;
            rgba[dst + 2] = b;
            rgba[dst + 3] = 255;
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xaudio_downmixes_be_frame_and_drains_stereo() {
        let audio = AudioSystem::new();
        let id = audio.register_client(0x8200_1000, 0x1000);
        let mut frame = vec![0u8; XAUDIO_FRAME_BYTES];
        // Write 0.5 to FL channel (plane 0) and 0.25 to FR channel (plane 1)
        for s in 0..XAUDIO_FRAME_SAMPLES {
            frame[s * 4..s * 4 + 4].copy_from_slice(&0.5f32.to_be_bytes());
            let fr_off = (XAUDIO_FRAME_SAMPLES + s) * 4;
            frame[fr_off..fr_off + 4].copy_from_slice(&0.25f32.to_be_bytes());
        }
        audio.submit_render_frame(id, &frame);
        assert_eq!(audio.driver_tic(), 1);
        let mut out = [0.0f32; 8];
        let n = audio.drain_stereo_pcm(&mut out);
        assert_eq!(n, 8);
        assert!((out[0] - 0.5).abs() < 1e-6);
        assert!((out[1] - 0.25).abs() < 1e-6);
        assert!(audio.unregister_client(id));
    }

    #[test]
    fn xma_context_allocation_reuses_freed_slots() {
        let audio = AudioSystem::new();
        let idx = audio.alloc_xma_context().expect("alloc slot 0");
        assert_eq!(idx, 0);
        audio.free_xma_context(idx);
        assert_eq!(audio.alloc_xma_context(), Some(0));
    }

    #[test]
    fn video_format_detection_and_yuv420p_conversion() {
        assert_eq!(detect_video_format(b"BIKi\x00\x00"), VideoFormat::Bink1);
        assert_eq!(detect_video_format(b"KB2i\x00\x00"), VideoFormat::Bink2);
        assert_eq!(
            detect_video_format(&[0x30, 0x26, 0xB2, 0x75, 0x8E]),
            VideoFormat::WmvAsf
        );
        // Pure neutral white Y=255, U=128, V=128 -> RGBA (255,255,255,255)
        let rgba = yuv420p_to_rgba8(2, 2, &[255; 4], &[128], &[128]);
        assert_eq!(&rgba[0..4], &[255, 255, 255, 255]);
    }
}
