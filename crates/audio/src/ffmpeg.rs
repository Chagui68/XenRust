//! FFmpeg's `xma2` decoder, loaded from `avcodec-62.dll` at run time (ADR-026).
//!
//! The DLLs come from `XENRUST_FFMPEG_DIR` or the executable's folder. Without them the XMA
//! contexts stay silent, as in stage A of ADR-017. Only the first fields of `AVPacket`, `AVFrame`
//! and `AVCodecParameters` are touched: their offsets have not moved since FFmpeg 4.

use std::ffi::{CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::OnceLock;

use libloading::Library;

use crate::xma::PacketDecoder;

type Ptr = *mut c_void;

const PACKET_DATA: usize = 24;
const PACKET_SIZE: usize = 32;
const FRAME_NB_SAMPLES: usize = 112;
const FRAME_FORMAT: usize = 116;
const PAR_EXTRADATA: usize = 16;
const PAR_EXTRADATA_SIZE: usize = 24;
/// `AV_SAMPLE_FMT_FLTP`, what the `xma2` decoder outputs.
const SAMPLE_FMT_FLTP: c_int = 8;
/// `AV_INPUT_BUFFER_PADDING_SIZE`: zeroed bytes FFmpeg may read past an input buffer.
const PADDING: usize = 64;

#[derive(Debug)]
struct Api {
    find_decoder_by_name: unsafe extern "C" fn(*const c_char) -> Ptr,
    alloc_context3: unsafe extern "C" fn(Ptr) -> Ptr,
    free_context: unsafe extern "C" fn(*mut Ptr),
    parameters_alloc: unsafe extern "C" fn() -> Ptr,
    parameters_free: unsafe extern "C" fn(*mut Ptr),
    parameters_to_context: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
    open2: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> c_int,
    flush_buffers: unsafe extern "C" fn(Ptr),
    packet_alloc: unsafe extern "C" fn() -> Ptr,
    packet_free: unsafe extern "C" fn(*mut Ptr),
    send_packet: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
    receive_frame: unsafe extern "C" fn(Ptr, Ptr) -> c_int,
    frame_alloc: unsafe extern "C" fn() -> Ptr,
    frame_free: unsafe extern "C" fn(*mut Ptr),
    mallocz: unsafe extern "C" fn(usize) -> Ptr,
    opt_set: unsafe extern "C" fn(Ptr, *const c_char, *const c_char, c_int) -> c_int,
    /// Keeps the DLLs loaded while the functions above are used.
    _libs: [Library; 2],
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| match load() {
        Ok(api) => {
            println!("XMA music: FFmpeg xma2 decoder loaded");
            Some(api)
        }
        Err(e) => {
            println!("XMA music off (ADR-026): {e}");
            None
        }
    })
    .as_ref()
}

fn load() -> Result<Api, String> {
    let dir = std::env::var_os("XENRUST_FFMPEG_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(std::env::current_exe().ok()?.parent()?.to_path_buf()))
        .ok_or("no folder for the FFmpeg DLLs")?;
    let open = |name: &str| {
        let path = dir.join(name);
        open_in(&path).map_err(|e| format!("{}: {e}", path.display()))
    };
    let (avutil, avcodec) = (open("avutil-60.dll")?, open("avcodec-62.dll")?);
    // SAFETY: each type is the C signature of the FFmpeg 8 function of that name, and the
    // libraries stay loaded in `_libs` while the pointers live.
    unsafe {
        Ok(Api {
            find_decoder_by_name: sym(&avcodec, "avcodec_find_decoder_by_name")?,
            alloc_context3: sym(&avcodec, "avcodec_alloc_context3")?,
            free_context: sym(&avcodec, "avcodec_free_context")?,
            parameters_alloc: sym(&avcodec, "avcodec_parameters_alloc")?,
            parameters_free: sym(&avcodec, "avcodec_parameters_free")?,
            parameters_to_context: sym(&avcodec, "avcodec_parameters_to_context")?,
            open2: sym(&avcodec, "avcodec_open2")?,
            flush_buffers: sym(&avcodec, "avcodec_flush_buffers")?,
            packet_alloc: sym(&avcodec, "av_packet_alloc")?,
            packet_free: sym(&avcodec, "av_packet_free")?,
            send_packet: sym(&avcodec, "avcodec_send_packet")?,
            receive_frame: sym(&avcodec, "avcodec_receive_frame")?,
            frame_alloc: sym(&avutil, "av_frame_alloc")?,
            frame_free: sym(&avutil, "av_frame_free")?,
            mallocz: sym(&avutil, "av_mallocz")?,
            opt_set: sym(&avutil, "av_opt_set")?,
            _libs: [avutil, avcodec],
        })
    }
}

/// # Safety
/// `T` must be the type of the symbol `name` exports.
unsafe fn sym<T: Copy>(lib: &Library, name: &str) -> Result<T, String> {
    let c = format!("{name}\0");
    // SAFETY: the caller vouches for `T`.
    unsafe { lib.get::<T>(c.as_bytes()) }
        .map(|s| *s)
        .map_err(|e| format!("{name}: {e}"))
}

#[cfg(windows)]
fn open_in(path: &Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library as WinLibrary};
    // SAFETY: loading FFmpeg runs only its DLL initialisers. The altered search path finds
    // avcodec's own dependencies (avutil, swresample) in the same folder.
    unsafe { WinLibrary::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH) }.map(Library::from)
}

#[cfg(not(windows))]
fn open_in(path: &Path) -> Result<Library, libloading::Error> {
    // SAFETY: loading FFmpeg runs only its library initialisers.
    unsafe { Library::new(path) }
}

/// Appends `left` (and `right`) as the hardware writes PCM: 16-bit big-endian samples, channels
/// interleaved, clamped to [-1, 1] and scaled by 32767, like Xenia's `ConvertFrame`.
fn push_pcm(left: &[f32], right: Option<&[f32]>, out: &mut Vec<u8>) {
    let s = |v: f32| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_be_bytes();
    for (i, &l) in left.iter().enumerate() {
        out.extend(s(l));
        if let Some(r) = right {
            out.extend(s(r.get(i).copied().unwrap_or(0.0)));
        }
    }
}

/// One XMA context's FFmpeg decoder.
#[derive(Debug)]
struct Xma2Decoder {
    api: &'static Api,
    ctx: Ptr,
    packet: Ptr,
    frame: Ptr,
    input: Vec<u8>,
}

// SAFETY: the FFmpeg objects belong to this decoder alone, and the APU uses it under a mutex.
unsafe impl Send for Xma2Decoder {}

/// Opens an `xma2` decoder for one stream of `sample_rate` Hz; `None` without FFmpeg.
pub fn xma2_decoder(sample_rate: u32, stereo: bool) -> Option<Box<dyn PacketDecoder>> {
    let api = api()?;
    let rate = CString::new(sample_rate.to_string()).ok()?;
    let layout = if stereo { c"stereo" } else { c"mono" };
    // SAFETY: FFmpeg calls on objects FFmpeg allocated; field offsets per the module docs.
    unsafe {
        let codec = (api.find_decoder_by_name)(c"xma2".as_ptr());
        if codec.is_null() {
            return None;
        }
        let mut ctx = (api.alloc_context3)(codec);
        let mut par = (api.parameters_alloc)();
        // A 34-byte XMA2WAVEFORMATEX whose NumStreams is 1: a context decodes one stream.
        let extradata = (api.mallocz)(34 + PADDING).cast::<u8>();
        let ok = !ctx.is_null() && !par.is_null() && !extradata.is_null() && {
            extradata.write(1);
            let p = par.cast::<u8>();
            p.add(PAR_EXTRADATA)
                .cast::<*mut u8>()
                .write_unaligned(extradata);
            p.add(PAR_EXTRADATA_SIZE)
                .cast::<c_int>()
                .write_unaligned(34);
            (api.parameters_to_context)(ctx, par) >= 0
                && (api.opt_set)(ctx, c"ar".as_ptr(), rate.as_ptr(), 0) >= 0
                && (api.opt_set)(ctx, c"ch_layout".as_ptr(), layout.as_ptr(), 0) >= 0
                && (api.open2)(ctx, codec, null_mut()) >= 0
        };
        // Frees the extradata too; the context keeps its own copy.
        (api.parameters_free)(&mut par);
        if !ok {
            (api.free_context)(&mut ctx);
            return None;
        }
        Some(Box::new(Xma2Decoder {
            api,
            ctx,
            packet: (api.packet_alloc)(),
            frame: (api.frame_alloc)(),
            input: vec![0; 2048 + PADDING],
        }))
    }
}

impl PacketDecoder for Xma2Decoder {
    fn decode(&mut self, packet: &[u8], out: &mut Vec<u8>) {
        let n = packet.len().min(self.input.len() - PADDING);
        self.input[..n].copy_from_slice(&packet[..n]);
        let api = self.api;
        // SAFETY: the packet points at `input`, which outlives the call (FFmpeg copies it);
        // frame planes hold `nb_samples` floats each.
        unsafe {
            let p = self.packet.cast::<u8>();
            p.add(PACKET_DATA)
                .cast::<*mut u8>()
                .write_unaligned(self.input.as_mut_ptr());
            p.add(PACKET_SIZE)
                .cast::<c_int>()
                .write_unaligned(n as c_int);
            if (api.send_packet)(self.ctx, self.packet) < 0 {
                return;
            }
            while (api.receive_frame)(self.ctx, self.frame) >= 0 {
                let f = self.frame.cast::<u8>();
                let samples = f.add(FRAME_NB_SAMPLES).cast::<c_int>().read_unaligned();
                if f.add(FRAME_FORMAT).cast::<c_int>().read_unaligned() != SAMPLE_FMT_FLTP {
                    continue;
                }
                let samples = usize::try_from(samples).unwrap_or(0);
                let plane = |i: usize| f.cast::<*const f32>().add(i).read_unaligned();
                let left = std::slice::from_raw_parts(plane(0), samples);
                let right =
                    (!plane(1).is_null()).then(|| std::slice::from_raw_parts(plane(1), samples));
                push_pcm(left, right, out);
            }
        }
    }

    fn reset(&mut self) {
        // SAFETY: `ctx` is an open decoder.
        unsafe { (self.api.flush_buffers)(self.ctx) }
    }
}

impl Drop for Xma2Decoder {
    fn drop(&mut self) {
        // SAFETY: each object came from its FFmpeg allocator and is freed once.
        unsafe {
            (self.api.frame_free)(&mut self.frame);
            (self.api.packet_free)(&mut self.packet);
            (self.api.free_context)(&mut self.ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_is_interleaved_big_endian_and_clamped() {
        let mut out = Vec::new();
        push_pcm(&[0.5, -2.0], Some(&[1.0, 0.0]), &mut out);
        assert_eq!(out, [0x3F, 0xFF, 0x7F, 0xFF, 0x80, 0x01, 0, 0]);
        out.clear();
        push_pcm(&[1.0], None, &mut out);
        assert_eq!(out, [0x7F, 0xFF]);
    }

    /// Needs `XENRUST_FFMPEG_DIR` (the folder of `avcodec-62.dll`) and the audio of "Happy"
    /// extracted to `generated/re/ui`; skips without them.
    #[test]
    fn ffmpeg_decodes_real_xma2_packets() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../generated/re/ui/cache__itf_cooked__x360__world__jd2015__happy__audio__happy.wav.ckd",
        );
        let (Ok(raki), Some(mut d)) = (std::fs::read(file), xma2_decoder(48_000, true)) else {
            eprintln!("skipped: no FFmpeg DLL or no extracted audio");
            return;
        };
        let start = u32::from_be_bytes(raki[0x3C..0x40].try_into().unwrap()) as usize;
        let mut out = Vec::new();
        for packet in raki[start..].as_chunks::<2048>().0.iter().take(100) {
            d.decode(packet, &mut out);
        }
        // About 3,000 stereo samples per packet, and the music is not silent.
        assert!(out.len() > 100 * 2500 * 4, "{} bytes", out.len());
        let peak = out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| i16::from_be_bytes(*s).unsigned_abs())
            .max();
        assert!(peak > Some(10_000), "peak {peak:?}");
    }
}
