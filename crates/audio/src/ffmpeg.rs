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

use crate::xma::{PacketDecoder, continued_bits};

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
const AV_LOG_ERROR: c_int = 16;
const PACKET_BYTES: usize = 2048;
const PACKET_HEADER_BITS: usize = 32;
const FRAME_SAMPLES: usize = 512;
/// FFmpeg drops the first frame after a flush, and the start of the second.
const DROPPED_FRAMES: usize = 2;
/// The frames FFmpeg keeps back until a stream ends, to cut its end off.
const HELD_FRAMES: usize = 8;
/// A frame without sound, mono and stereo: 15 bits of length first, as in every frame.
const SILENT_FRAME: [(u64, usize); 2] = [
    (
        0b000000000111001_111111100000000111000000000000000000000011,
        57,
    ),
    (
        0b000000000111110_11111110000000000000100000010000001000000100011,
        62,
    ),
];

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
        // Errors only: it warns of the start it drops after every flush.
        let set_level: unsafe extern "C" fn(c_int) = sym(&avutil, "av_log_set_level")?;
        set_level(AV_LOG_ERROR);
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

/// The bits of one frame, its 15 bits of length first.
type Frame = Vec<bool>;

/// Cuts packets into frames, which may go on from one packet to the next.
#[derive(Debug, Default)]
struct Cutter {
    /// The start of a frame whose end is in the next packet.
    part: Frame,
}

impl Cutter {
    /// The frames that end in `packet`, but for one whose start wasn't here.
    fn cut(&mut self, packet: &[u8]) -> Vec<Frame> {
        let bits: Vec<bool> = packet[PACKET_HEADER_BITS / 8..]
            .iter()
            .flat_map(|b| (0..8).map(move |i| b & 0x80 >> i != 0))
            .collect();
        let length = |bits: &[bool]| {
            let first = bits.get(..15)?;
            Some(first.iter().fold(0, |v, &b| v << 1 | usize::from(b)))
        };
        let continued = (continued_bits(packet) as usize).min(bits.len());
        let (end, mut rest) = bits.split_at(continued);
        let mut frames = Vec::new();
        if !self.part.is_empty() && continued != 0 {
            self.part.extend(end);
            match length(&self.part) {
                Some(len) if len > self.part.len() && rest.is_empty() => return frames,
                Some(len) if len == self.part.len() => frames.push(std::mem::take(&mut self.part)),
                _ => {}
            }
        }
        self.part.clear();
        while let Some(len @ 15..0x7FFF) = length(rest) {
            if len > rest.len() {
                break;
            }
            let (frame, after) = rest.split_at(len);
            frames.push(frame.to_vec());
            rest = after;
            if frame.last() == Some(&false) {
                break; // the last that ends in this packet
            }
        }
        if length(rest) != Some(0x7FFF) {
            self.part = rest.to_vec();
        }
        frames
    }
}

/// Packets with `frames` and nothing else. Ones fill the last: the length of a frame that never
/// comes.
fn packets_of(frames: &[Frame]) -> Vec<u8> {
    let room = PACKET_BYTES * 8 - PACKET_HEADER_BITS;
    let mut bits = frames.concat();
    let ends: Vec<usize> = frames
        .iter()
        .scan(0, |at, f| {
            *at += f.len();
            Some(*at)
        })
        .collect();
    for &end in &ends {
        // A frame's last bit says that another follows it in the packet. FFmpeg looks no further
        // without, and finds out itself when there is none.
        bits[end - 1] = true;
    }
    let mut out = Vec::new();
    for (n, bits) in bits.chunks(room).enumerate() {
        let from = n * room;
        // A frame starts at 0 and where another ends.
        let starts = std::iter::once(&0).chain(ends.split_last().map_or(&[][..], |l| l.1));
        let count = starts.filter(|&&s| s / room == n).count().min(63) as u32;
        let continued = match ends.iter().position(|&e| e > from) {
            Some(f) if f > 0 && ends[f - 1] == from || from == 0 => 0,
            Some(f) => (ends[f] - from).min(room) as u32,
            None => 0,
        };
        let start = out.len();
        out.extend((count << 26 | continued << 11 | 1 << 8).to_be_bytes());
        out.resize(start + PACKET_BYTES, 0xFF);
        for (i, _) in bits.iter().enumerate().filter(|b| !*b.1) {
            out[start + PACKET_HEADER_BITS / 8 + i / 8] &= !(0x80 >> (i % 8));
        }
    }
    out
}

fn silent_frames(stereo: bool, n: usize) -> Vec<Frame> {
    let (frame, len) = SILENT_FRAME[usize::from(stereo)];
    vec![(0..len).rev().map(|i| frame >> i & 1 != 0).collect(); n]
}

/// One XMA context's FFmpeg decoder.
///
/// FFmpeg drops the start of what it decodes and keeps back the last [`HELD_FRAMES`] frames until
/// the stream ends, while the hardware writes a packet's frames at once, and games wait for them.
/// So a packet's frames are decoded between the ones before them, which the first needs, and
/// silence.
#[derive(Debug)]
struct Xma2Decoder {
    api: &'static Api,
    ctx: Ptr,
    packet: Ptr,
    frame: Ptr,
    stereo: bool,
    input: Vec<u8>,
    cutter: Cutter,
    /// The last [`DROPPED_FRAMES`] frames.
    before: Vec<Frame>,
}

// SAFETY: the FFmpeg objects belong to this decoder alone, and the APU uses it under a mutex.
unsafe impl Send for Xma2Decoder {}

/// Opens an `xma2` decoder for one stream of `sample_rate` Hz; `None` without FFmpeg.
pub fn xma2_decoder(sample_rate: u32, stereo: bool) -> Option<Box<dyn PacketDecoder>> {
    Some(Box::new(open(sample_rate, stereo)?))
}

fn open(sample_rate: u32, stereo: bool) -> Option<Xma2Decoder> {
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
        Some(Xma2Decoder {
            api,
            ctx,
            packet: (api.packet_alloc)(),
            frame: (api.frame_alloc)(),
            stereo,
            input: vec![0; PACKET_BYTES + PADDING],
            cutter: Cutter::default(),
            before: silent_frames(stereo, DROPPED_FRAMES),
        })
    }
}

impl Xma2Decoder {
    /// Appends what FFmpeg has ready after `packet`.
    fn feed(&mut self, packet: &[u8], out: &mut Vec<u8>) {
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
}

impl Xma2Decoder {
    /// What FFmpeg makes of `frames` after `before`: their samples, and some before them.
    fn pcm_of(&mut self, frames: &[Frame]) -> Vec<u8> {
        let silence = silent_frames(self.stereo, HELD_FRAMES);
        let mut pcm = Vec::new();
        // SAFETY: `ctx` is an open decoder.
        unsafe { (self.api.flush_buffers)(self.ctx) }
        for part in [&self.before[..], frames, &silence].map(packets_of) {
            for packet in part.chunks(PACKET_BYTES) {
                self.feed(packet, &mut pcm);
            }
        }
        pcm
    }
}

impl PacketDecoder for Xma2Decoder {
    fn decode(&mut self, packet: &[u8], out: &mut Vec<u8>) {
        let frames = self.cutter.cut(packet);
        if frames.is_empty() {
            return;
        }
        let bytes = frames.len() * FRAME_SAMPLES * if self.stereo { 4 } else { 2 };
        let pcm = self.pcm_of(&frames);
        // The last samples are the packet's, but for the frames that did not decode.
        out.resize(out.len() + bytes.saturating_sub(pcm.len()), 0);
        out.extend(&pcm[pcm.len().saturating_sub(bytes)..]);
        self.before.extend(frames);
        self.before.drain(..self.before.len() - DROPPED_FRAMES);
    }

    fn reset(&mut self) {
        self.cutter = Cutter::default();
        self.before = silent_frames(self.stereo, DROPPED_FRAMES);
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

    /// Needs `XENRUST_FFMPEG_DIR` (the folder of `avcodec-62.dll`); skips without it.
    #[test]
    fn every_packet_gives_all_its_frames_at_once() {
        for (rate, stereo) in [24_000, 32_000, 44_100, 48_000]
            .into_iter()
            .flat_map(|rate| [(rate, false), (rate, true)])
        {
            let Some(mut d) = open(rate, stereo) else {
                eprintln!("skipped: no FFmpeg DLL");
                return;
            };
            let frame = FRAME_SAMPLES * if stereo { 4 } else { 2 };
            // 400 go on into a second packet, with a frame that lies in both.
            for frames in [1, HELD_FRAMES, 400] {
                let mut frames = silent_frames(stereo, frames);
                // Each was the last of its packet: none follows it there.
                frames
                    .iter_mut()
                    .for_each(|f| *f.last_mut().unwrap() = false);
                // The second frame of `before` is the first that FFmpeg gives, or what is left of it.
                let got = d.pcm_of(&frames).len();
                let want = frames.len() * frame..(frames.len() + 1) * frame;
                assert!(want.contains(&got), "{got} of {want:?} at {rate} Hz");
                let mut out = Vec::new();
                for packet in packets_of(&frames).chunks(PACKET_BYTES) {
                    d.decode(packet, &mut out);
                }
                assert_eq!(out.len(), frames.len() * frame);
            }
        }
    }

    /// Frames of `lengths` bits, each with other bits after its length.
    fn frames_of(lengths: &[usize]) -> Vec<Frame> {
        let frame = |(n, &len): (usize, &usize)| {
            let bits = (0..len).map(|i| match i {
                0..15 => len >> (14 - i) & 1 != 0,
                _ => i == len - 1 || (i * 7 + n) % 5 < 2,
            });
            bits.collect()
        };
        lengths.iter().enumerate().map(frame).collect()
    }

    #[test]
    fn frames_that_go_on_in_the_next_packet_are_cut_whole() {
        // 16,352 bits fit in a packet. The third frame goes on into the second packet, one starts
        // with its last 10 bits, too few for a length, and one is longer than a packet.
        let frames = frames_of(&[6_000, 7_000, 5_000, 14_694, 20_000, 100, 200]);
        let packets = packets_of(&frames);
        let packets: Vec<&[u8]> = packets.chunks(PACKET_BYTES).collect();
        assert_eq!(packets.len(), 4);
        let mut cutter = Cutter::default();
        let cut: Vec<Vec<Frame>> = packets.iter().map(|p| cutter.cut(p)).collect();
        assert_eq!(cut.iter().map(Vec::len).collect::<Vec<_>>(), [2, 2, 0, 3]);
        assert_eq!(cut.concat(), frames);
        // From the second packet on, as after a loop: only the frame whose start is missing is.
        let mut cutter = Cutter::default();
        let cut: Vec<Frame> = packets[1..].iter().flat_map(|p| cutter.cut(p)).collect();
        assert_eq!(cut, frames[3..]);
        // Nothing after a frame that says it is the last counts, whatever it looks like.
        let at = PACKET_HEADER_BITS + 6_000 - 1;
        let mut last = packets[0].to_vec();
        last[at / 8] &= !(0x80 >> (at % 8));
        assert_eq!(Cutter::default().cut(&last).len(), 1);
        // The frame that the last packet left open isn't finished by another sound's packet.
        let mut cutter = Cutter::default();
        cutter.cut(packets[0]);
        assert_eq!(cutter.cut(packets[0]), frames[..2]);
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
