//! Xbox 360 XMA hardware: the APU registers at `0x7FEA_0000` and the 64-byte `XMA_CONTEXT_DATA`
//! contexts they kick (ADR-017).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use xenrust_cpu::GuestMemory;

/// Base of the APU register window (`0x7FEA_0000..0x7FEB_0000`).
pub const APU_MMIO_BASE: u32 = 0x7FEA_0000;
const BYTES_PER_PACKET: u32 = 2048;
const BITS_PER_PACKET: u32 = BYTES_PER_PACKET * 8;
const BITS_PER_PACKET_HEADER: u32 = 32;
const BYTES_PER_OUTPUT_BLOCK: usize = 256;
/// Output blocks one frame fills per channel: 512 samples x 2 bytes / 256.
const BLOCKS_PER_FRAME_CHANNEL: u32 = 4;
/// Hz of each `XMA_CONTEXT_DATA.sample_rate` value.
const SAMPLE_RATES: [u32; 4] = [24_000, 32_000, 44_100, 48_000];

/// Turns a context's 2048-byte packets into the PCM the hardware writes: 16-bit big-endian
/// samples, channels interleaved (ADR-026).
pub trait PacketDecoder: Send + std::fmt::Debug {
    /// Appends the PCM of the frames that end in `packet`.
    fn decode(&mut self, packet: &[u8], out: &mut Vec<u8>);
    /// Forgets the stream so far, after a loop back to an earlier packet.
    fn reset(&mut self);
}

/// Makes a context's decoder from its sample rate (Hz) and stereo flag; `None` keeps it silent.
pub type DecoderFactory = fn(u32, bool) -> Option<Box<dyn PacketDecoder>>;

/// What a context keeps between kicks.
#[derive(Debug, Default)]
struct Stream {
    /// Silent output blocks still owed by the frame being emitted, when there is no decoder.
    pending: u32,
    /// Decoded PCM not yet in the output ring.
    pcm: VecDeque<u8>,
    /// The decoder and the sample rate and stereo flag it was made for.
    decoder: Option<(u32, bool, Box<dyn PacketDecoder>)>,
    /// The output ring and the write offset as the last kick left them.
    stopped_at: Option<(u32, u32)>,
}

/// APU register indexes (byte offset / 4).
mod reg {
    pub const CONTEXT_ARRAY_ADDRESS: usize = 0x600;
    pub const CURRENT_CONTEXT_INDEX: usize = 0x606;
    pub const KICK: usize = 0x650;
    pub const CLEAR: usize = 0x6A0;
    /// One bit per context: 256 contexts in 8 registers per group.
    pub const GROUP_LEN: usize = 8;
}

const fn bits(w: u32, shift: u32, n: u32) -> u32 {
    (w >> shift) & ((1 << n) - 1)
}

fn put(w: &mut u32, shift: u32, n: u32, v: u32) {
    let m = ((1u32 << n) - 1) << shift;
    *w = (*w & !m) | ((v << shift) & m);
}

/// The fields of the 64-byte big-endian `XMA_CONTEXT_DATA` the hardware reads and updates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct XmaContextData {
    pub input_buffer_0_packet_count: u32,
    pub loop_count: u32,
    pub input_buffer_0_valid: bool,
    pub input_buffer_1_valid: bool,
    pub output_buffer_block_count: u32,
    pub output_buffer_write_offset: u32,
    pub input_buffer_1_packet_count: u32,
    pub subframe_decode_count: u32,
    pub output_buffer_padding: u32,
    pub sample_rate: u32,
    pub is_stereo: bool,
    pub output_buffer_valid: bool,
    /// Bit offset into the current input buffer.
    pub input_buffer_read_offset: u32,
    pub loop_start: u32,
    pub loop_end: u32,
    pub current_buffer: u32,
    pub input_buffer_0_ptr: u32,
    pub input_buffer_1_ptr: u32,
    pub output_buffer_ptr: u32,
    pub output_buffer_read_offset: u32,
}

impl XmaContextData {
    pub fn from_words(w: &[u32; 16]) -> Self {
        Self {
            input_buffer_0_packet_count: bits(w[0], 0, 12),
            loop_count: bits(w[0], 12, 8),
            input_buffer_0_valid: bits(w[0], 20, 1) != 0,
            input_buffer_1_valid: bits(w[0], 21, 1) != 0,
            output_buffer_block_count: bits(w[0], 22, 5),
            output_buffer_write_offset: bits(w[0], 27, 5),
            input_buffer_1_packet_count: bits(w[1], 0, 12),
            subframe_decode_count: bits(w[1], 20, 4),
            output_buffer_padding: bits(w[1], 24, 3),
            sample_rate: bits(w[1], 27, 2),
            is_stereo: bits(w[1], 29, 1) != 0,
            output_buffer_valid: bits(w[1], 31, 1) != 0,
            input_buffer_read_offset: bits(w[2], 0, 26),
            loop_start: bits(w[3], 0, 26),
            loop_end: bits(w[4], 0, 26),
            current_buffer: bits(w[4], 31, 1),
            input_buffer_0_ptr: w[5],
            input_buffer_1_ptr: w[6],
            output_buffer_ptr: w[7],
            output_buffer_read_offset: bits(w[9], 0, 5),
        }
    }

    /// Writes the fields back into `w`, keeping every other bit.
    pub fn to_words(&self, w: &mut [u32; 16]) {
        put(&mut w[0], 0, 12, self.input_buffer_0_packet_count);
        put(&mut w[0], 12, 8, self.loop_count);
        put(&mut w[0], 20, 1, u32::from(self.input_buffer_0_valid));
        put(&mut w[0], 21, 1, u32::from(self.input_buffer_1_valid));
        put(&mut w[0], 22, 5, self.output_buffer_block_count);
        put(&mut w[0], 27, 5, self.output_buffer_write_offset);
        put(&mut w[1], 0, 12, self.input_buffer_1_packet_count);
        put(&mut w[1], 20, 4, self.subframe_decode_count);
        put(&mut w[1], 24, 3, self.output_buffer_padding);
        put(&mut w[1], 27, 2, self.sample_rate);
        put(&mut w[1], 29, 1, u32::from(self.is_stereo));
        put(&mut w[1], 31, 1, u32::from(self.output_buffer_valid));
        put(&mut w[2], 0, 26, self.input_buffer_read_offset);
        put(&mut w[3], 0, 26, self.loop_start);
        put(&mut w[4], 0, 26, self.loop_end);
        put(&mut w[4], 31, 1, self.current_buffer);
        w[5] = self.input_buffer_0_ptr;
        w[6] = self.input_buffer_1_ptr;
        w[7] = self.output_buffer_ptr;
        put(&mut w[9], 0, 5, self.output_buffer_read_offset);
    }

    fn words(mem: &GuestMemory, va: u32) -> [u32; 16] {
        std::array::from_fn(|i| mem.read_be_u32(va + i as u32 * 4))
    }

    pub fn load(mem: &GuestMemory, va: u32) -> Self {
        Self::from_words(&Self::words(mem, va))
    }

    pub fn store(&self, mem: &GuestMemory, va: u32) {
        let mut w = Self::words(mem, va);
        self.to_words(&mut w);
        for (i, v) in w.into_iter().enumerate() {
            mem.write_be_u32(va + i as u32 * 4, v);
        }
    }

    fn input_valid(&self, buffer: u32) -> bool {
        if buffer == 0 {
            self.input_buffer_0_valid
        } else {
            self.input_buffer_1_valid
        }
    }

    /// Retires the current input buffer and starts reading the other one.
    fn swap_input_buffer(&mut self) {
        if self.current_buffer == 0 {
            self.input_buffer_0_valid = false;
        } else {
            self.input_buffer_1_valid = false;
        }
        self.current_buffer ^= 1;
        self.input_buffer_read_offset = BITS_PER_PACKET_HEADER;
    }

    /// Whether the next packet is the loop's first again. Whole packets are decoded, so a loop
    /// goes back after the packet that holds its end, which can be the buffer's last.
    fn loop_ended(&self) -> bool {
        self.loop_count != 0
            && self.loop_end > self.loop_start
            && self.input_buffer_read_offset >= self.loop_end
    }

    /// Moves past one input packet and returns its address, `None` when a buffer ran out, and
    /// whether the read went back to the loop start first.
    fn next_packet(&mut self, mem: &GuestMemory) -> (Option<u32>, bool) {
        let looped = self.loop_ended();
        if looped {
            self.input_buffer_read_offset = self.loop_start.max(BITS_PER_PACKET_HEADER);
            if self.loop_count != 255 {
                self.loop_count -= 1;
            }
        }
        if !self.input_valid(self.current_buffer) {
            self.swap_input_buffer();
            return (None, looped);
        }
        let (ptr, count) = if self.current_buffer == 0 {
            (self.input_buffer_0_ptr, self.input_buffer_0_packet_count)
        } else {
            (self.input_buffer_1_ptr, self.input_buffer_1_packet_count)
        };
        let index = self.input_buffer_read_offset / BITS_PER_PACKET;
        if index >= count {
            self.swap_input_buffer();
            return (None, looped);
        }
        self.input_buffer_read_offset = (index + 1) * BITS_PER_PACKET + BITS_PER_PACKET_HEADER;
        if index + 1 >= count && !self.loop_ended() {
            self.swap_input_buffer();
        }
        let packet = mem.physical_to_virtual(ptr) + index * BYTES_PER_PACKET;
        (Some(packet), looped)
    }
}

/// The 15 bits of `packet` from bit `at` on.
fn bits15(packet: &[u8], at: u32) -> u32 {
    (at..at + 15).fold(0, |v, i| {
        v << 1 | u32::from(packet[i as usize / 8] >> (7 - i % 8) & 1)
    })
}

/// Bits of `packet` that finish a frame of the packet before it.
pub(crate) fn continued_bits(packet: &[u8]) -> u32 {
    bits15(packet, 6)
}

/// How many frames of `packet` start after `bit` and end inside it.
fn frames_after(packet: &[u8], bit: u32) -> usize {
    let mut at = BITS_PER_PACKET_HEADER + continued_bits(packet);
    let mut n = 0;
    while at + 15 <= BITS_PER_PACKET {
        let len = bits15(packet, at); // a frame starts with its length
        if !(15..0x7FFF).contains(&len) || at + len > BITS_PER_PACKET {
            break;
        }
        n += usize::from(at > bit);
        at += len;
        if packet[(at as usize - 1) / 8] >> (7 - (at - 1) % 8) & 1 == 0 {
            break; // it says that no other follows
        }
    }
    n
}

/// Fills a kicked context's output ring with its decoded frames, or with silence when there is
/// no decoder (stage A of ADR-017). `decoded` counts the PCM bytes decoded.
fn work(
    mem: &GuestMemory,
    c: &mut XmaContextData,
    s: &mut Stream,
    factory: DecoderFactory,
    decoded: &AtomicU64,
) {
    let cap = c.output_buffer_block_count;
    if !c.output_buffer_valid || cap == 0 {
        return;
    }
    let read = c.output_buffer_read_offset % cap;
    let mut write = c.output_buffer_write_offset % cap;
    // Only the hardware moves these during a sound. A game that did starts another one in this
    // context, without clearing it first: what is left of the last one is not part of it.
    if (s.stopped_at).is_some_and(|at| at != (c.output_buffer_ptr, write)) {
        *s = Stream::default();
    }
    // The ring is empty when the offsets meet while the buffer is valid.
    let mut free = if write < read {
        read - write
    } else {
        cap - write + read
    };
    let per_pass = c.subframe_decode_count.max(1);
    let min_free = per_pass + c.output_buffer_padding;
    let blocks_per_frame = BLOCKS_PER_FRAME_CHANNEL << u32::from(c.is_stereo);
    let out = mem.physical_to_virtual(c.output_buffer_ptr);
    let format = (SAMPLE_RATES[c.sample_rate as usize & 3], c.is_stereo);
    if s.decoder.as_ref().is_none_or(|d| (d.0, d.1) != format) {
        s.decoder = factory(format.0, format.1).map(|d| (format.0, format.1, d));
        s.pcm.clear();
    }
    let mut block = [0u8; BYTES_PER_OUTPUT_BLOCK];
    let mut fresh = Vec::new();
    let mut empty_packets = 0;
    while free >= min_free {
        let ready = if s.decoder.is_some() {
            (s.pcm.len() / BYTES_PER_OUTPUT_BLOCK) as u32
        } else {
            s.pending
        };
        if ready > 0 {
            // A frame is delivered whole: the game only kicks again for new input.
            for _ in 0..ready.min(per_pass).min(free) {
                if s.decoder.is_some() {
                    for (b, v) in block.iter_mut().zip(s.pcm.drain(..BYTES_PER_OUTPUT_BLOCK)) {
                        *b = v;
                    }
                } else {
                    block = [0; BYTES_PER_OUTPUT_BLOCK];
                    s.pending -= 1;
                }
                let _ = mem.write_bytes(out + write * BYTES_PER_OUTPUT_BLOCK as u32, &block);
                write = (write + 1) % cap;
                free -= 1;
            }
            continue;
        }
        if !c.input_buffer_0_valid && !c.input_buffer_1_valid || empty_packets > 1024 {
            break;
        }
        let (packet, looped) = c.next_packet(mem);
        let Some(packet) = packet else {
            empty_packets += 1;
            continue;
        };
        let bytes = mem.read_bytes(packet, BYTES_PER_PACKET as usize);
        if let Some((_, _, d)) = &mut s.decoder {
            // A packet that starts with a whole frame needs none of the one before, and going on
            // from the loop's last frame, like the hardware, leaves no seam.
            if looped && continued_bits(&bytes) != 0 {
                d.reset();
            }
            fresh.clear();
            d.decode(&bytes, &mut fresh);
            // What follows the loop's last frame is not part of the loop.
            // shortcut: to the frame, not the subframe `XMA_CONTEXT_DATA` also gives.
            if c.loop_ended() {
                let frame = BYTES_PER_OUTPUT_BLOCK * blocks_per_frame as usize;
                // The loop's end from this packet's start (the read offset is past its header):
                // an end at the next packet's first frame leaves all of this one in the loop.
                let end = c.loop_end + BITS_PER_PACKET + BITS_PER_PACKET_HEADER
                    - c.input_buffer_read_offset;
                let after = frames_after(&bytes, end) * frame;
                fresh.truncate(fresh.len().saturating_sub(after));
            }
            decoded.fetch_add(fresh.len() as u64, Ordering::Relaxed);
            empty_packets += u32::from(fresh.is_empty());
            s.pcm.extend(&fresh);
        } else {
            // Stage A: as many silent frames as start in the packet (`packet[0] >> 2`).
            s.pending = u32::from(bytes[0] >> 2) * blocks_per_frame;
            empty_packets += u32::from(s.pending == 0);
        }
    }
    c.output_buffer_write_offset = write;
    s.stopped_at = Some((c.output_buffer_ptr, write));
    if free == 0 {
        c.output_buffer_valid = false;
    }
}

/// The APU's XMA registers and the state its contexts keep between kicks.
#[derive(Debug)]
pub struct Apu {
    regs: Mutex<Vec<u32>>,
    streams: Mutex<Vec<Stream>>,
    kicks: AtomicU64,
    decoded: AtomicU64,
    decoder: DecoderFactory,
}

impl Default for Apu {
    /// Decodes with FFmpeg when its DLLs are found (ADR-026).
    fn default() -> Self {
        Self::with_decoder(crate::ffmpeg::xma2_decoder)
    }
}

impl Apu {
    pub fn with_decoder(decoder: DecoderFactory) -> Self {
        Self {
            regs: Mutex::new(vec![0; 0x4000]),
            streams: Mutex::new(
                (0..crate::MAX_XMA_CONTEXTS)
                    .map(|_| Stream::default())
                    .collect(),
            ),
            kicks: AtomicU64::new(0),
            decoded: AtomicU64::new(0),
            decoder,
        }
    }

    /// Contexts kicked so far.
    pub fn kicks(&self) -> u64 {
        self.kicks.load(Ordering::Relaxed)
    }

    /// PCM bytes decoded so far.
    pub fn decoded_bytes(&self) -> u64 {
        self.decoded.load(Ordering::Relaxed)
    }

    /// A register read; `contexts` is the guest block of `XMA_CONTEXT_DATA` slots. Values are
    /// byte-reversed, as the game reads them with `lwbrx`.
    pub fn mmio_read32(&self, addr: u32, contexts: u32) -> u32 {
        let r = ((addr & 0xFFFF) / 4) as usize;
        let mut regs = self.regs.lock().unwrap_or_else(|e| e.into_inner());
        let v = match r {
            reg::CONTEXT_ARRAY_ADDRESS => GuestMemory::virtual_to_physical(contexts),
            // Rotates so the game's lock code never sees a context stuck in the hardware.
            reg::CURRENT_CONTEXT_INDEX => {
                regs[r] = (regs[r] + 1) % crate::MAX_XMA_CONTEXTS as u32;
                regs[r]
            }
            _ => regs[r],
        };
        v.swap_bytes()
    }

    /// `XMAEnableContext`: what the kernel does for a game that doesn't write the register itself.
    pub fn enable(&self, mem: &GuestMemory, id: u32, contexts: u32) {
        self.set_bit(mem, reg::KICK, id, contexts);
    }

    /// The part of `XMAInitializeContext` that stops a context and forgets what it played.
    pub fn clear(&self, mem: &GuestMemory, id: u32, contexts: u32) {
        self.set_bit(mem, reg::CLEAR, id, contexts);
    }

    fn set_bit(&self, mem: &GuestMemory, group: usize, id: u32, contexts: u32) {
        let addr = APU_MMIO_BASE + (group as u32 + id / 32) * 4;
        self.mmio_write32(mem, addr, (1u32 << (id % 32)).swap_bytes(), contexts);
    }

    /// A register write (byte-reversed, from `stwbrx`). Kicks run the contexts at once, so a lock
    /// never has to wait for one.
    pub fn mmio_write32(&self, mem: &GuestMemory, addr: u32, val: u32, contexts: u32) {
        let r = ((addr & 0xFFFF) / 4) as usize;
        let v = val.swap_bytes();
        self.regs.lock().unwrap_or_else(|e| e.into_inner())[r] = v;
        let group = |base: usize| {
            (base..base + reg::GROUP_LEN)
                .contains(&r)
                .then(|| (r - base) * 32)
        };
        let (kick, clear) = (group(reg::KICK), group(reg::CLEAR));
        let Some(first) = kick.or(clear) else {
            return;
        };
        let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        for id in (0..32).filter(|b| v & (1 << b) != 0).map(|b| first + b) {
            let va = contexts + id as u32 * 64;
            let mut c = XmaContextData::load(mem, va);
            if kick.is_some() {
                self.kicks.fetch_add(1, Ordering::Relaxed);
                work(mem, &mut c, &mut streams[id], self.decoder, &self.decoded);
            } else {
                c.input_buffer_0_valid = false;
                c.input_buffer_1_valid = false;
                c.output_buffer_valid = false;
                c.input_buffer_read_offset = BITS_PER_PACKET_HEADER;
                c.output_buffer_read_offset = 0;
                c.output_buffer_write_offset = 0;
                streams[id] = Stream::default();
            }
            c.store(mem, va);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xenrust_cpu::GuestMemory;

    fn store(mem: &GuestMemory, va: u32, w: &[u32; 16]) {
        for (i, &v) in w.iter().enumerate() {
            mem.write_be_u32(va + i as u32 * 4, v);
        }
    }

    #[test]
    fn context_data_uses_the_hardware_bit_layout() {
        let mut w = [0u32; 16];
        w[0] = 3 | (2 << 12) | (1 << 20) | (16 << 22) | (5 << 27);
        w[1] = 2 | (4 << 20) | (3 << 27) | (1 << 29) | (1 << 31);
        w[2] = 0x1234;
        w[3] = 0x20;
        w[4] = 0x40 | (1 << 31);
        w[5] = 0x0010_0000;
        w[6] = 0x0020_0000;
        w[7] = 0x0030_0000;
        w[9] = 7 | (1 << 31);
        let c = XmaContextData::from_words(&w);
        assert_eq!(
            (
                c.input_buffer_0_packet_count,
                c.loop_count,
                c.input_buffer_0_valid,
                c.output_buffer_block_count
            ),
            (3, 2, true, 16)
        );
        assert_eq!(c.output_buffer_write_offset, 5);
        assert_eq!(
            (
                c.input_buffer_1_packet_count,
                c.subframe_decode_count,
                c.sample_rate,
                c.is_stereo,
                c.output_buffer_valid
            ),
            (2, 4, 3, true, true)
        );
        assert_eq!(
            (
                c.input_buffer_read_offset,
                c.loop_start,
                c.loop_end,
                c.current_buffer
            ),
            (0x1234, 0x20, 0x40, 1)
        );
        assert_eq!(
            (
                c.input_buffer_0_ptr,
                c.input_buffer_1_ptr,
                c.output_buffer_ptr,
                c.output_buffer_read_offset
            ),
            (0x10_0000, 0x20_0000, 0x30_0000, 7)
        );
        let mut back = w;
        c.to_words(&mut back);
        assert_eq!(back, w, "storing writes back the same bits");
    }

    #[test]
    fn a_kick_turns_input_packets_into_output_frames() {
        let mem = GuestMemory::new().unwrap();
        let phys = GuestMemory::virtual_to_physical;
        let contexts = mem.alloc_physical(64 * 4, 256).unwrap();
        let input = mem.alloc_physical(2 * 2048, 2048).unwrap();
        let output = mem.alloc_physical(16 * 256, 256).unwrap();
        mem.write_bytes(input, &[3 << 2, 0, 0, 0]).unwrap(); // packet 0: 3 frames start here
        mem.write_bytes(input + 2048, &[3 << 2, 0, 0, 0]).unwrap(); // packet 1: 3 more
        mem.write_bytes(output, &[0xAA; 16 * 256]).unwrap();
        let mut w = [0u32; 16];
        w[0] = 2 | (1 << 20) | (16 << 22); // 2 packets in buffer 0, valid, 16 output blocks
        w[1] = (4 << 20) | (3 << 27) | (1 << 31); // 4 subframes per pass, 48 kHz, mono, output valid
        w[2] = 32; // just past packet 0's header
        w[5] = phys(input);
        w[7] = phys(output);
        let ctx1 = contexts + 64;
        store(&mem, ctx1, &w);

        let apu = Apu::with_decoder(|_, _| None);
        assert_eq!(
            apu.mmio_read32(0x7FEA_1800, contexts).swap_bytes(),
            phys(contexts)
        );
        apu.mmio_write32(&mem, 0x7FEA_1940, (1u32 << 1).swap_bytes(), contexts); // kick context 1

        // Packet 0's 3 frames fill 12 blocks; packet 1 fills the last 4 and keeps 8 for later.
        let c = XmaContextData::load(&mem, ctx1);
        assert_eq!(
            c.output_buffer_write_offset, 0,
            "16 blocks written, wrapped to the read offset"
        );
        assert!(
            !c.output_buffer_valid,
            "a full output buffer goes back to the game"
        );
        assert!(
            !c.input_buffer_0_valid,
            "both packets of buffer 0 were read"
        );
        assert_eq!(c.current_buffer, 1);
        assert!(
            mem.read_bytes(output, 16 * 256).iter().all(|&b| b == 0),
            "stage A writes silence"
        );

        // The game plays 8 blocks and kicks again: the 8 kept blocks fill the ring.
        let mut w = [0u32; 16];
        for (i, v) in w.iter_mut().enumerate() {
            *v = mem.read_be_u32(ctx1 + i as u32 * 4);
        }
        let mut c = XmaContextData::from_words(&w);
        c.output_buffer_read_offset = 8;
        c.output_buffer_valid = true;
        c.to_words(&mut w);
        store(&mem, ctx1, &w);
        apu.mmio_write32(&mem, 0x7FEA_1940, (1u32 << 1).swap_bytes(), contexts);
        let c = XmaContextData::load(&mem, ctx1);
        assert_eq!(c.output_buffer_write_offset, 8);
        assert!(!c.output_buffer_valid);
    }

    /// Emits 640 numbered bytes (2.5 output blocks) per packet and counts resets.
    #[derive(Debug, Default)]
    struct Counter {
        next: u8,
    }
    static RESETS: AtomicU64 = AtomicU64::new(0);

    impl PacketDecoder for Counter {
        fn decode(&mut self, _packet: &[u8], out: &mut Vec<u8>) {
            for _ in 0..640 {
                out.push(self.next);
                self.next = self.next.wrapping_add(1);
            }
        }
        fn reset(&mut self) {
            RESETS.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn counter(_rate: u32, _stereo: bool) -> Option<Box<dyn PacketDecoder>> {
        Some(Box::new(Counter::default()))
    }

    fn mono_context(mem: &GuestMemory, packets: u32, blocks: u32) -> (u32, u32, u32) {
        let phys = GuestMemory::virtual_to_physical;
        let contexts = mem.alloc_physical(64, 256).unwrap();
        let input = mem.alloc_physical(packets * 2048, 2048).unwrap();
        let output = mem.alloc_physical(blocks * 256, 256).unwrap();
        let mut w = [0u32; 16];
        w[0] = packets | (1 << 20) | (blocks << 22); // buffer 0 valid
        w[1] = (1 << 20) | (3 << 27) | (1 << 31); // 1 subframe per pass, 48 kHz, mono
        w[2] = 32;
        w[5] = phys(input);
        w[7] = phys(output);
        store(mem, contexts, &w);
        (contexts, input, output)
    }

    #[test]
    fn decoded_pcm_fills_the_ring_in_order_across_kicks() {
        let mem = GuestMemory::new().unwrap();
        let (ctx, _, output) = mono_context(&mem, 3, 4);
        let apu = Apu::with_decoder(counter);
        apu.mmio_write32(&mem, 0x7FEA_1940, 1u32.swap_bytes(), ctx); // kick context 0
        // Two packets give 1280 bytes: four blocks fill the ring, 256 bytes wait.
        let ring = mem.read_bytes(output, 4 * 256);
        assert!(ring.iter().enumerate().all(|(i, &b)| b == i as u8));
        let mut c = XmaContextData::load(&mem, ctx);
        assert_eq!(
            (c.output_buffer_write_offset, c.output_buffer_valid),
            (0, false)
        );

        // The game plays two blocks: the waiting bytes, then packet 2, refill them.
        c.output_buffer_read_offset = 2;
        c.output_buffer_valid = true;
        c.store(&mem, ctx);
        apu.mmio_write32(&mem, 0x7FEA_1940, 1u32.swap_bytes(), ctx);
        let ring = mem.read_bytes(output, 2 * 256);
        assert!(ring.iter().enumerate().all(|(i, &b)| b == (1024 + i) as u8));
        assert_eq!(apu.decoded_bytes(), 3 * 640);
    }

    /// Emits 640 times the packet's first byte.
    #[derive(Debug)]
    struct Echo;

    impl PacketDecoder for Echo {
        fn decode(&mut self, packet: &[u8], out: &mut Vec<u8>) {
            out.extend([packet[0]; 640]);
        }
        fn reset(&mut self) {}
    }

    #[test]
    fn a_new_sound_starts_without_the_rest_of_the_last_one() {
        let mem = GuestMemory::new().unwrap();
        // It has its own ring, or starts elsewhere in the same one.
        for (own_ring, start) in [(true, 0), (false, 2)] {
            let (ctx, input, mut output) = mono_context(&mem, 2, 4);
            let apu = Apu::with_decoder(|_, _| Some(Box::new(Echo)));
            mem.write_bytes(input, &[1; 2 * 2048]).unwrap();
            apu.mmio_write32(&mem, 0x7FEA_1940, 1u32.swap_bytes(), ctx);
            assert_eq!(mem.read_bytes(output, 4 * 256), [1; 4 * 256]);

            // The 256 bytes left did not fit.
            mem.write_bytes(input, &[2; 2 * 2048]).unwrap();
            if own_ring {
                output = mem.alloc_physical(4 * 256, 256).unwrap();
            }
            let mut c = XmaContextData::load(&mem, ctx);
            c.output_buffer_ptr = GuestMemory::virtual_to_physical(output);
            (c.output_buffer_read_offset, c.output_buffer_write_offset) = (start, start);
            (c.output_buffer_valid, c.input_buffer_0_valid) = (true, true);
            (c.current_buffer, c.input_buffer_read_offset) = (0, 32);
            c.store(&mem, ctx);
            apu.mmio_write32(&mem, 0x7FEA_1940, 1u32.swap_bytes(), ctx);
            assert_eq!(mem.read_bytes(output, 4 * 256), [2; 4 * 256]);
        }
    }

    #[test]
    fn a_loop_whose_end_is_inside_the_last_packet_goes_on() {
        // Kinect Sports' crowd: loop 255, from packet 0 to 67.63 of 68. It died after one pass.
        let mem = GuestMemory::new().unwrap();
        let (ctx, _, _) = mono_context(&mem, 2, 4);
        let mut c = XmaContextData::load(&mem, ctx);
        (c.loop_count, c.loop_start, c.loop_end) = (255, 32, 2048 * 8 + 9000);
        c.store(&mem, ctx);
        let apu = Apu::with_decoder(counter);
        for _ in 0..20 {
            apu.mmio_write32(&mem, 0x7FEA_1940, 1u32.swap_bytes(), ctx);
            c = XmaContextData::load(&mem, ctx);
            assert!(c.input_buffer_0_valid, "an endless loop keeps its buffer");
            c.output_buffer_valid = true; // the game played the whole ring
            c.store(&mem, ctx);
        }
        assert!(apu.decoded_bytes() >= 20 * 1024);

        // Without the loop the same buffer ends.
        c.loop_count = 0;
        c.store(&mem, ctx);
        apu.mmio_write32(&mem, 0x7FEA_1940, 1u32.swap_bytes(), ctx);
        assert!(!XmaContextData::load(&mem, ctx).input_buffer_0_valid);
    }

    #[test]
    fn the_frames_after_a_loop_end_are_counted() {
        let mut packet = vec![0u8; 2048];
        let mut put = |at: u32, v: u32| {
            for k in (0..15).filter(|k| v >> (14 - k) & 1 != 0) {
                packet[((at + k) / 8) as usize] |= 0x80 >> ((at + k) % 8);
            }
        };
        put(6, 100); // the first frame starts 100 bits after the header
        put(132, 5000);
        put(5132 - 1, 1 << 14); // another follows
        put(5132, 5000);
        put(10132 - 1, 1 << 14);
        put(10132, 5000);
        put(15132, 200); // what is left after the last, as that one says
        assert_eq!(frames_after(&packet, 0), 3);
        assert_eq!(
            frames_after(&packet, 5132),
            1,
            "the loop's last frame is heard"
        );
        assert_eq!(frames_after(&packet, 16000), 0);
    }

    #[test]
    fn a_loop_that_ends_where_the_next_packet_starts_keeps_its_last_packet() {
        // The loop's end is the first frame of packet 1: all of packet 0 is in the loop.
        let mem = GuestMemory::new().unwrap();
        let (ctx, input, _) = mono_context(&mem, 2, 8);
        let mut packet = vec![0u8; 2048];
        for at in [32u32, 5032, 10032] {
            for k in (0..15).filter(|k| 5000u32 >> (14 - k) & 1 != 0) {
                packet[((at + k) / 8) as usize] |= 0x80 >> ((at + k) % 8);
            }
        }
        mem.write_bytes(input, &packet).unwrap();
        let mut c = XmaContextData::load(&mem, ctx);
        (c.loop_count, c.loop_start, c.loop_end) = (1, 32, 2048 * 8 + 32);
        c.store(&mem, ctx);
        let apu = Apu::with_decoder(counter);
        apu.mmio_write32(&mem, 0x7FEA_1940, 1u32.swap_bytes(), ctx);
        // Packet 0, packet 0 again after the loop, then packet 1: none of them cut.
        assert_eq!(apu.decoded_bytes(), 3 * 640);
    }

    #[test]
    fn a_loop_back_resets_the_decoder() {
        let mem = GuestMemory::new().unwrap();
        let (ctx, input, _) = mono_context(&mem, 2, 4);
        mem.write_be_u32(input, 100 << 11); // packet 0 starts inside a frame of the one before
        let mut c = XmaContextData::load(&mem, ctx);
        (c.loop_count, c.loop_start, c.loop_end) = (1, 32, 2048 * 8 + 32);
        c.input_buffer_read_offset = c.loop_end;
        c.store(&mem, ctx);
        let before = RESETS.load(Ordering::Relaxed);
        Apu::with_decoder(counter).mmio_write32(&mem, 0x7FEA_1940, 1u32.swap_bytes(), ctx);
        assert_eq!(RESETS.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn a_clear_resets_the_context_buffers() {
        let mem = GuestMemory::new().unwrap();
        let contexts = mem.alloc_physical(64 * 34, 256).unwrap();
        let ctx33 = contexts + 33 * 64;
        let mut w = [0u32; 16];
        w[0] = 1 | (1 << 20) | (1 << 21) | (4 << 22) | (2 << 27);
        w[1] = 1 << 31;
        w[2] = 5000;
        w[9] = 3;
        store(&mem, ctx33, &w);
        Apu::default().mmio_write32(&mem, 0x7FEA_1A84, (1u32 << 1).swap_bytes(), contexts); // clear 33
        let c = XmaContextData::load(&mem, ctx33);
        assert!(!c.input_buffer_0_valid && !c.input_buffer_1_valid && !c.output_buffer_valid);
        assert_eq!(c.input_buffer_read_offset, 32);
        assert_eq!(
            (c.output_buffer_write_offset, c.output_buffer_read_offset),
            (0, 0)
        );
    }
}
