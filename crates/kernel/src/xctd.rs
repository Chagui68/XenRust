//! XCTD ("compressed title data") disc files, which XenRust serves decompressed (ADR-039).
//! Layout, read off Kinect Sports' bundles and checked against the game's own XAPI decoder:
//! `[magic 0x0FF512ED][version][u32][flags: section count in bits 6..16][section sizes]`, the
//! sizes u32 or packed in 20 bits each (padded to a whole word), then each section as LZX frames `[u16 BE size][block]` of 32 KiB output (the last one
//! shorter), window 128 KiB, a fresh stream per section. A frame never crosses a 128 KiB file
//! chunk: the rest of the chunk is padding. A section that starts a chunk with size 0 is stored:
//! its bytes follow as they are.

use lzxd::{Lzxd, WindowSize};

pub const MAGIC: u32 = 0x0FF5_12ED;
/// Flag: the section sizes are whole words, not 20-bit fields.
const WIDE: u32 = 0x0040_0000;
const FRAME: usize = 0x8000;
const CHUNK: usize = 0x2_0000;

fn be32(d: &[u8], o: usize) -> Option<usize> {
    d.get(o..o + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn be16(d: &[u8], o: usize) -> Option<usize> {
    d.get(o..o + 2)
        .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
}

/// The decompressed bytes of a whole XCTD file, or None if it is not one or does not decode.
pub fn decompress(data: &[u8]) -> Option<Vec<u8>> {
    if be32(data, 0)? != MAGIC as usize {
        return None;
    }
    let flags = be32(data, 12)?;
    let count = (flags >> 6) & 0x3FF;
    let bits = if flags & WIDE as usize != 0 { 32 } else { 20 };
    let size = |i: usize| {
        // 20-bit fields start on a byte or halfway through one.
        let word = be32(data, 16 + bits * i / 8)?;
        Some(((word << (bits * i % 8)) & 0xFFFF_FFFF) >> (32 - bits))
    };
    let sizes: Vec<usize> = (0..count).map(size).collect::<Option<_>>()?;
    let mut off = 16 + 4 * (bits * count).div_ceil(32);
    let mut out = Vec::with_capacity(sizes.iter().sum());
    for size in sizes {
        let mut lzx = Lzxd::new(WindowSize::KB128);
        let mut left = size;
        while left > 0 {
            let mut n = be16(data, off)?;
            let stored = loop {
                if n == 0 && left == size && off.is_multiple_of(CHUNK) {
                    break true;
                }
                if n != 0 && off / CHUNK == (off + 1 + n) / CHUNK {
                    break false;
                }
                off = (off / CHUNK + 1) * CHUNK;
                n = be16(data, off)?;
            };
            if stored {
                out.extend_from_slice(data.get(off + 2..off + 2 + size)?);
                off += 2 + size;
                break;
            }
            let mut block = data.get(off + 2..off + 2 + n)?.to_vec();
            block.resize(n + 16, 0);
            let want = left.min(FRAME);
            let frame = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                lzx.decompress_next(&block, want).map(<[u8]>::to_vec)
            }))
            .ok()?
            .ok()?;
            out.extend_from_slice(&frame);
            off += 2 + n;
            left -= want;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An XCTD file of a compressed section holding `data` and a stored chunk-sized one.
    fn xctd(data: &[u8], stored: &[u8]) -> Vec<u8> {
        let frames = lzxc::Encoder::new(lzxc::WindowSize::KB128).encode_stream(data);
        let mut f = Vec::new();
        let sizes = [
            MAGIC,
            1,
            0,
            WIDE | 2 << 6 | 0x22,
            data.len() as u32,
            stored.len() as u32,
        ];
        for w in sizes {
            f.extend(w.to_be_bytes());
        }
        for fr in frames {
            if f.len() / CHUNK != (f.len() + 2 + fr.len() - 1) / CHUNK {
                f.resize((f.len() / CHUNK + 1) * CHUNK, 0xEE);
            }
            f.extend((fr.len() as u16).to_be_bytes());
            f.extend(fr);
        }
        f.resize((f.len() / CHUNK + 1) * CHUNK, 0);
        f.extend([0, 0]);
        f.extend(stored);
        f
    }

    #[test]
    fn an_xctd_file_decompresses_to_its_sections() {
        let data: Vec<u8> = (0..300_000u32)
            .map(|i| (i * 7 % 251) as u8 ^ (i >> 12) as u8)
            .collect();
        let stored: Vec<u8> = (0..CHUNK - 2).map(|i| (i * 31 % 253) as u8).collect();
        let mut both = data.clone();
        both.extend(&stored);
        assert_eq!(decompress(&xctd(&data, &stored)).unwrap(), both);
        assert!(decompress(b"CAFF08.11.07.0040").is_none());
    }

    /// An uncompressed LZX block; the stream's first one has the E8 bit before it.
    fn raw_block(first: bool, data: &[u8]) -> Vec<u8> {
        let header = (0b011 << 24 | data.len() as u32) << if first { 4 } else { 5 };
        let mut b = Vec::new();
        b.extend(((header >> 16) as u16).to_le_bytes());
        b.extend((header as u16).to_le_bytes());
        for r in [1u32; 3] {
            b.extend(r.to_le_bytes());
        }
        b.extend(data);
        b
    }

    /// An XCTD file with the given header words after the magic, then each block as a frame.
    fn file(words: &[u32], blocks: &[Vec<u8>]) -> Vec<u8> {
        let mut f = MAGIC.to_be_bytes().to_vec();
        for w in words {
            f.extend(w.to_be_bytes());
        }
        for b in blocks {
            f.extend((b.len() as u16).to_be_bytes());
            f.extend(b);
        }
        f
    }

    #[test]
    fn section_sizes_are_20_bits_wide_without_the_wide_flag() {
        let (a, b) = (vec![7u8; 100], vec![9u8; 3]);
        // 100 and 3 as 00064 00003, padded to whole words.
        let words = [1, 0, 2 << 6 | 0x22, 0x0006_4000, 0x0300_0000];
        let f = file(&words, &[raw_block(true, &a), raw_block(true, &b)]);
        assert_eq!(decompress(&f).unwrap(), [a, b].concat());
    }

    #[test]
    fn an_odd_uncompressed_block_that_ends_a_frame_takes_no_byte_from_the_next_one() {
        // Two of Kinect Sports' bundles have this; lzxd 0.2.7 loses the stream there.
        let data: Vec<u8> = (0..FRAME + 10).map(|i| (i % 251) as u8).collect();
        let mut first = raw_block(true, &data[..1]);
        first.push(0); // padding to 16 bits
        first.extend(raw_block(false, &data[1..FRAME]));
        let words = [1, 0, WIDE | 1 << 6 | 0x22, data.len() as u32];
        let f = file(&words, &[first, raw_block(false, &data[FRAME..])]);
        assert_eq!(decompress(&f).unwrap(), data);
    }
}
