//! Xenos textures in guest memory: fetch constants, Xenia's `Tiled2D` addressing and conversion
//! of the base level to host RGBA8 with the fetch constant's swizzle applied (Step 6.3).

/// Byte offset of block (`x`, `y`) in a 2D tiled surface, exactly like Xenia's `Tiled2D`.
/// `pitch_aligned` is in blocks and a multiple of 32; `bpb_log2` is log2 of bytes per block.
pub fn tiled_2d(x: u32, y: u32, pitch_aligned: u32, bpb_log2: u32) -> u32 {
    let outer = ((y >> 5) * (pitch_aligned >> 5) + (x >> 5)) << 6;
    let inner = (((y >> 1) & 7) << 3) | (x & 7);
    let oib = (outer | inner) << bpb_log2;
    let bank = (y >> 4) & 1;
    let pipe = ((x >> 3) & 3) ^ (((y >> 3) & 1) << 1);
    ((y & 1) << 4)
        | (pipe << 6)
        | (bank << 11)
        | (oib & 0xF)
        | (((oib >> 4) & 1) << 5)
        | (((oib >> 5) & 7) << 8)
        | ((oib >> 8) << 12)
}

/// The fields of a 6-dword texture fetch constant that the decoder needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextureFetch {
    pub format: u32,
    pub endian: u32,
    pub tiled: bool,
    /// Physical base address of the base level.
    pub base: u32,
    /// Row pitch in pixels.
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    /// 0 = 1D, 1 = 2D, 2 = 3D, 3 = cube.
    pub dimension: u32,
    /// Four 3-bit selectors (0-3 = XYZW, 4 = 0, 5 = 1).
    pub swizzle: u32,
    /// Small mip levels share one packed tail tile; see `base_offset`.
    pub packed_mips: bool,
    /// `num_format`: samples are whole numbers (0..65535 for k_16), not 0..1.
    pub integer: bool,
}

impl TextureFetch {
    pub fn decode(d: [u32; 6]) -> Self {
        let dimension = (d[5] >> 9) & 3;
        let (width, height) = match dimension {
            0 => ((d[2] & 0xFF_FFFF) + 1, 1),
            2 => ((d[2] & 0x7FF) + 1, ((d[2] >> 11) & 0x7FF) + 1),
            _ => ((d[2] & 0x1FFF) + 1, ((d[2] >> 13) & 0x1FFF) + 1),
        };
        Self {
            format: d[1] & 0x3F,
            endian: (d[1] >> 6) & 3,
            tiled: d[0] >> 31 != 0,
            base: d[1] & 0xFFFF_F000,
            pitch: ((d[0] >> 22) & 0x1FF) << 5,
            width,
            height,
            dimension,
            swizzle: (d[3] >> 1) & 0xFFF,
            packed_mips: (d[5] >> 11) & 1 != 0,
            integer: d[3] & 1 != 0,
        }
    }

    /// Block offset of the base level: with packed mips and a side of 16 texels or less it sits
    /// in the tail tile, 16 texels down when wider than tall, else 16 right (Xenia's
    /// `GetPackedMipOffset` for mip 0).
    fn base_offset(&self, bw: u32) -> (u32, u32) {
        let (lw, lh) = (
            self.width.next_power_of_two().ilog2(),
            self.height.next_power_of_two().ilog2(),
        );
        if !self.packed_mips || lw.min(lh) > 4 {
            (0, 0)
        } else if lw > lh {
            (0, 16 / bw)
        } else {
            (16 / bw, 0)
        }
    }

    /// `(block width in texels, log2 bytes per block)`, `None` for unsupported formats.
    fn block(&self) -> Option<(u32, u32)> {
        Some(match self.format {
            2 | 8 | 9 => (1, 0),
            3 | 4 | 5 | 10 | 15 | 24 | 30 => (1, 1),
            6 | 7 | 14 | 16 | 17 | 25 | 31 | 36 => (1, 2),
            26 | 32 | 37 => (1, 3),
            38 => (1, 4),
            18 => (4, 3),
            19 | 20 => (4, 4),
            _ => return None,
        })
    }

    /// Bytes of guest memory the base level spans, from `base`.
    pub fn guest_extent(&self) -> Option<usize> {
        let (bw, bpb_log2) = self.block()?;
        let rows = self.height.div_ceil(bw) + self.base_offset(bw).1;
        let pitch = self.pitch.max(self.width).div_ceil(bw);
        Some(if self.tiled {
            ((pitch.next_multiple_of(32) * rows.next_multiple_of(32)) << bpb_log2) as usize
        } else {
            ((pitch << bpb_log2).next_multiple_of(256) * rows) as usize
        })
    }
}

/// Reads the base level of `t` from guest memory as RGBA8.
pub fn read_rgba8(mem: &xenrust_cpu::GuestMemory, t: &TextureFetch) -> Option<Vec<u8>> {
    let extent = t.guest_extent()?;
    let va = mem.physical_to_virtual(t.base);
    if t.base == 0 || !mem.is_committed(va) {
        return None;
    }
    to_rgba8(&mem.read_bytes(va, extent), t)
}

/// Converts the base level stored in `data` (guest bytes from `base`) to RGBA8, row by row.
/// `None` for formats the decoder does not handle yet.
// shortcut: base level only, signed and gamma formats read as unsigned; upgrade when a texture
// shows wrong.
pub fn to_rgba8(data: &[u8], t: &TextureFetch) -> Option<Vec<u8>> {
    let (w, h) = (t.width as usize, t.height as usize);
    let mut out = vec![0u8; w * h * 4];
    if t.block()? == (1, 0) {
        // One byte per texel (e.g. 1280x720 Y and 640x360 U/V video planes):
        // in both linear and `tiled_2d` (bpb_log2 = 0), every 8 horizontally aligned pixels
        // `(x8..x8+8, y)` are 8 contiguous bytes in guest RAM, so compute the address once per 8 px.
        let lut: [[u8; 4]; 256] =
            std::array::from_fn(|v| swizzle(texel(t.format, &[v as u8]), t.swizzle, 0, 255));
        let pitch = t.pitch.max(t.width);
        let pitch_aligned = pitch.next_multiple_of(32);
        let row_bytes = (pitch as usize).next_multiple_of(256);
        let (ox, oy) = t.base_offset(1);
        debug_assert!(ox.is_multiple_of(8));
        for y in 0..h {
            let gy = y as u32 + oy;
            let row_out = &mut out[y * w * 4..(y + 1) * w * 4];
            let mut x = 0usize;
            while x < w {
                let gx = x as u32 + ox;
                let off = if t.tiled {
                    tiled_2d(gx, gy, pitch_aligned, 0) as usize
                } else {
                    gy as usize * row_bytes + gx as usize
                };
                let count = (w - x).min(8);
                if let Some(src) = data.get(off..off + count) {
                    let dst = &mut row_out[x * 4..(x + count) * 4];
                    for (px, &b) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src) {
                        *px = lut[usize::from(b)];
                    }
                }
                x += 8;
            }
        }
        return Some(out);
    }
    let bw = for_each_block(data, t, |bx, by, block| {
        // Uncompressed formats skip the 16-texel block: most of the time on video frames.
        if bx.1 == 1 {
            if bx.0 < w && by < h {
                let o = (by * w + bx.0) * 4;
                out[o..o + 4].copy_from_slice(&swizzle(texel(t.format, block), t.swizzle, 0, 255));
            }
            return;
        }
        let texels = decode_block(t.format, block);
        for (i, c) in texels.iter().enumerate().take(bx.1 * bx.1) {
            let (x, y) = (bx.0 + i % bx.1, by + i / bx.1);
            if x < w && y < h {
                let o = (y * w + x) * 4;
                out[o..o + 4].copy_from_slice(&swizzle(*c, t.swizzle, 0, 255));
            }
        }
    });
    bw.map(|_| out)
}

/// k_16 at full precision as RGBA32 floats (little-endian): the value itself for an integer
/// fetch, else value / 65535, where `to_rgba8` keeps only the high byte. JD2015's Kinect
/// silhouette samples k_16 as integers and reads the player index from the low 3 bits.
// shortcut: k_16 only; other 16-bit formats still go through RGBA8 until one shows wrong.
pub fn k16_to_rgba32f(data: &[u8], t: &TextureFetch) -> Option<Vec<u8>> {
    if t.format != 24 {
        return None;
    }
    let scale = if t.integer { 1.0 } else { 1.0 / 65535.0 };
    let w = t.width as usize;
    let mut out = vec![0u8; w * t.height as usize * 16];
    for_each_block(data, t, |(x, _), y, b| {
        let v = f32::from(u16::from_le_bytes([b[0], b[1]])) * scale;
        let px = swizzle([v; 4], t.swizzle, 0.0, 1.0).map(f32::to_le_bytes);
        out[(y * w + x) * 16..][..16].copy_from_slice(px.as_flattened());
    })?;
    Some(out)
}

/// Calls `f((x, block width), y, little-endian bytes)` for each block of the base level of `t`
/// inside `data`; `None` for formats without a known block size.
fn for_each_block(
    data: &[u8],
    t: &TextureFetch,
    mut f: impl FnMut((usize, usize), usize, &[u8]),
) -> Option<()> {
    let (bw, bpb_log2) = t.block()?;
    let bpb = 1usize << bpb_log2;
    let pitch = t.pitch.max(t.width).div_ceil(bw);
    let row_bytes = ((pitch as usize) << bpb_log2).next_multiple_of(256);
    let mut block = [0u8; 16];
    let (ox, oy) = t.base_offset(bw);
    for by in 0..t.height.div_ceil(bw) {
        for bx in 0..t.width.div_ceil(bw) {
            let (gx, gy) = (bx + ox, by + oy);
            let off = if t.tiled {
                tiled_2d(gx, gy, pitch.next_multiple_of(32), bpb_log2) as usize
            } else {
                gy as usize * row_bytes + ((gx as usize) << bpb_log2)
            };
            let Some(src) = data.get(off..off + bpb) else {
                continue;
            };
            let bytes = if t.endian == 0 {
                src
            } else {
                block[..bpb].copy_from_slice(src);
                swap_endian(&mut block[..bpb], t.endian);
                &block[..bpb]
            };
            f(((bx * bw) as usize, bw as usize), (by * bw) as usize, bytes);
        }
    }
    Some(())
}

/// Xenos `GpuSwap` on guest bytes, leaving them little-endian.
pub(crate) fn swap_endian(b: &mut [u8], endian: u32) {
    match endian {
        1 => b
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .for_each(|c| c.swap(0, 1)),
        2 => b
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|c| c.reverse()),
        3 => b.as_chunks_mut::<4>().0.iter_mut().for_each(|c| {
            c.swap(0, 2);
            c.swap(1, 3);
        }),
        _ => {}
    }
}

fn swizzle<T: Copy>(c: [T; 4], sw: u32, zero: T, one: T) -> [T; 4] {
    std::array::from_fn(|i| match (sw >> (3 * i)) & 7 {
        s @ 0..=3 => c[s as usize],
        4 => zero,
        5 => one,
        _ => c[i],
    })
}

fn expand(v: u32, bits: u32) -> u8 {
    ((v * 255 + ((1 << bits) - 1) / 2) / ((1 << bits) - 1)) as u8
}

fn unit(f: f32) -> u8 {
    (f.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// One texel of an uncompressed format as `[x, y, z, w]`.
/// Missing components repeat the last one, like Xenos does before the swizzle.
fn texel(format: u32, b: &[u8]) -> [u8; 4] {
    let u16_at = |i: usize| u32::from(u16::from_le_bytes([b[i], b[i + 1]]));
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let half = |i: usize| unit(half_to_f32(u16_at(i) as u16));
    let float = |i: usize| unit(f32::from_bits(u32_at(i)));
    match format {
        2 | 8 | 9 => [b[0]; 4],
        3 => {
            let v = u16_at(0);
            let a = if v >> 15 != 0 { 255 } else { 0 };
            [
                expand(v & 31, 5),
                expand((v >> 5) & 31, 5),
                expand((v >> 10) & 31, 5),
                a,
            ]
        }
        4 | 5 => {
            let v = u16_at(0);
            let (xb, yb) = if format == 4 { (5, 6) } else { (6, 5) };
            let z = expand(v >> (xb + yb), 16 - xb - yb);
            [
                expand(v & ((1 << xb) - 1), xb),
                expand((v >> xb) & ((1 << yb) - 1), yb),
                z,
                z,
            ]
        }
        6 | 14 => [b[0], b[1], b[2], b[3]],
        7 => {
            let v = u32_at(0);
            [
                expand(v & 1023, 10),
                expand((v >> 10) & 1023, 10),
                expand((v >> 20) & 1023, 10),
                expand(v >> 30, 2),
            ]
        }
        10 => [b[0], b[1], b[1], b[1]],
        15 => {
            let v = u16_at(0);
            std::array::from_fn(|i| expand((v >> (4 * i)) & 15, 4))
        }
        16 | 17 => {
            let v = u32_at(0);
            let bits = if format == 16 {
                [11, 11, 10]
            } else {
                [10, 11, 11]
            };
            let x = expand(v & ((1 << bits[0]) - 1), bits[0]);
            let y = expand((v >> bits[0]) & ((1 << bits[1]) - 1), bits[1]);
            let z = expand(v >> (bits[0] + bits[1]), bits[2]);
            [x, y, z, z]
        }
        24 => [b[1]; 4],
        25 => [b[1], b[3], b[3], b[3]],
        26 => [b[1], b[3], b[5], b[7]],
        30 => [half(0); 4],
        31 => [half(0), half(2), half(2), half(2)],
        32 => [half(0), half(2), half(4), half(6)],
        36 => [float(0); 4],
        37 => [float(0), float(4), float(4), float(4)],
        38 => [float(0), float(4), float(8), float(12)],
        _ => [0; 4],
    }
}

/// Texels of one block, row by row; formats with 1x1 blocks fill only the first.
fn decode_block(format: u32, b: &[u8]) -> [[u8; 4]; 16] {
    match format {
        18 => bc1(&b[0..8], true),
        19 => {
            let mut px = bc1(&b[8..16], false);
            for (i, p) in px.iter_mut().enumerate() {
                p[3] = expand(u32::from(b[i / 2] >> (4 * (i % 2))) & 15, 4);
            }
            px
        }
        20 => {
            let mut px = bc1(&b[8..16], false);
            let a = bc3_alpha(&b[0..8]);
            for (p, a) in px.iter_mut().zip(a) {
                p[3] = a;
            }
            px
        }
        _ => {
            let mut out = [[0; 4]; 16];
            out[0] = texel(format, b);
            out
        }
    }
}

fn rgb565(v: u16) -> [u32; 3] {
    let v = u32::from(v);
    [
        u32::from(expand(v >> 11, 5)),
        u32::from(expand((v >> 5) & 63, 6)),
        u32::from(expand(v & 31, 5)),
    ]
}

/// A BC1 color block; `punch_through` enables the 3-color + transparent mode of DXT1.
fn bc1(b: &[u8], punch_through: bool) -> [[u8; 4]; 16] {
    let (c0, c1) = (
        u16::from_le_bytes([b[0], b[1]]),
        u16::from_le_bytes([b[2], b[3]]),
    );
    let (p0, p1) = (rgb565(c0), rgb565(c1));
    let mix = |a: u32, b: u32, wa: u32, wb: u32| ((a * wa + b * wb) / (wa + wb)) as u8;
    let mut pal = [[0u8; 4]; 4];
    for i in 0..3 {
        pal[0][i] = p0[i] as u8;
        pal[1][i] = p1[i] as u8;
        if c0 > c1 || !punch_through {
            pal[2][i] = mix(p0[i], p1[i], 2, 1);
            pal[3][i] = mix(p0[i], p1[i], 1, 2);
        } else {
            pal[2][i] = mix(p0[i], p1[i], 1, 1);
        }
    }
    pal[0][3] = 255;
    pal[1][3] = 255;
    pal[2][3] = 255;
    pal[3][3] = if c0 > c1 || !punch_through { 255 } else { 0 };
    let idx = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    std::array::from_fn(|i| pal[((idx >> (2 * i)) & 3) as usize])
}

fn bc3_alpha(b: &[u8]) -> [u8; 16] {
    let (a0, a1) = (u32::from(b[0]), u32::from(b[1]));
    let mut pal = [0u8; 8];
    pal[0] = a0 as u8;
    pal[1] = a1 as u8;
    if a0 > a1 {
        for i in 1..7 {
            pal[i + 1] = ((a0 * (7 - i as u32) + a1 * i as u32) / 7) as u8;
        }
    } else {
        for i in 1..5 {
            pal[i + 1] = ((a0 * (5 - i as u32) + a1 * i as u32) / 5) as u8;
        }
        pal[7] = 255;
    }
    let bits = b[2..8]
        .iter()
        .rev()
        .fold(0u64, |acc, &v| (acc << 8) | u64::from(v));
    std::array::from_fn(|i| pal[((bits >> (3 * i)) & 7) as usize])
}

pub(crate) fn half_to_f32(h: u16) -> f32 {
    let (s, e, m) = (
        u32::from(h >> 15),
        u32::from((h >> 10) & 31),
        u32::from(h & 1023),
    );
    let bits = match (e, m) {
        (0, 0) => s << 31,
        (0, _) => return if s != 0 { -1.0 } else { 1.0 } * m as f32 * 2f32.powi(-24),
        (31, _) => (s << 31) | 0x7F80_0000 | (m << 13),
        _ => (s << 31) | ((e + 112) << 23) | (m << 13),
    };
    f32::from_bits(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiled_2d_matches_xenia_reference_offsets() {
        let cases = [
            ((0, 0, 32, 2), 0),
            ((1, 0, 32, 2), 4),
            ((0, 1, 32, 2), 16),
            ((8, 0, 32, 2), 64),
            ((0, 2, 32, 2), 256),
            ((0, 8, 32, 2), 1152),
            ((0, 16, 32, 2), 2048),
            ((32, 0, 64, 2), 4096),
        ];
        for ((x, y, p, b), want) in cases {
            assert_eq!(tiled_2d(x, y, p, b), want, "({x}, {y}) pitch {p}");
        }
    }

    #[test]
    fn tiled_2d_is_a_permutation_of_one_macro_tile() {
        let mut seen = vec![false; 1024];
        for y in 0..32 {
            for x in 0..32 {
                let off = tiled_2d(x, y, 32, 2) as usize;
                assert_eq!(off % 4, 0);
                assert!(!seen[off / 4], "({x}, {y}) reuses {off}");
                seen[off / 4] = true;
            }
        }
    }

    #[test]
    fn fetch_constant_fields_decode() {
        let d = [
            2 | (40 << 22) | (1 << 31),
            6 | (2 << 6) | 0x1234_5000,
            1279 | (719 << 13),
            (2 | (1 << 3) | (5 << 9)) << 1,
            0,
            1 << 9,
        ];
        let t = TextureFetch::decode(d);
        assert_eq!(
            t,
            TextureFetch {
                format: 6,
                endian: 2,
                tiled: true,
                base: 0x1234_5000,
                pitch: 1280,
                width: 1280,
                height: 720,
                dimension: 1,
                swizzle: 2 | (1 << 3) | (5 << 9),
                packed_mips: false,
                integer: false,
            }
        );
    }

    #[test]
    fn k16_keeps_its_low_bits_and_reads_whole_numbers_when_integer() {
        // JD2015's Kinect silhouette samples k_16 as integers (fetch dword 3 bit 0) and takes the
        // player index from the low 3 bits: depth 2500 mm << 3 | player 1, then an empty pixel.
        let mut d = [2 | 1 << 22, 24 | 1 << 6, 1, 0x688 << 1 | 1, 0, 1 << 9];
        let mut row = vec![0u8; 256];
        row[..2].copy_from_slice(&(2500u16 << 3 | 1).to_be_bytes());
        let px = |v: f32| v.to_le_bytes().repeat(4);
        let t = TextureFetch::decode(d);
        assert!(t.integer);
        let want = [px(20001.0), px(0.0)].concat();
        assert_eq!(k16_to_rgba32f(&row, &t), Some(want));
        d[3] &= !1;
        let want = [px(20001.0 / 65535.0), px(0.0)].concat();
        assert_eq!(k16_to_rgba32f(&row, &TextureFetch::decode(d)), Some(want));
    }

    #[test]
    fn tiled_k8_video_planes_decode_through_the_byte_table() {
        // Video planes are tiled k_8; swizzle xyz from x, w = 1.
        let t = TextureFetch {
            format: 2,
            endian: 0,
            swizzle: 5 << 9,
            ..argb_fetch(true, 32, 32)
        };
        let data: Vec<u8> = (0..4096u32).map(|i| (i * 7) as u8).collect();
        let rgba = to_rgba8(&data, &t).expect("k_8 decodes");
        for (x, y) in [(0, 0), (5, 3), (31, 31), (17, 9)] {
            let v = data[tiled_2d(x, y, 32, 0) as usize];
            let o = ((y * 32 + x) * 4) as usize;
            assert_eq!(rgba[o..o + 4], [v, v, v, 255], "({x}, {y})");
        }
    }

    fn argb_fetch(tiled: bool, w: u32, h: u32) -> TextureFetch {
        TextureFetch {
            format: 6,
            endian: 2,
            tiled,
            base: 0,
            pitch: w,
            width: w,
            height: h,
            dimension: 1,
            // D3D A8R8G8B8: X = B, Y = G, Z = R, W = A after the 8in32 swap.
            swizzle: 2 | (1 << 3) | (3 << 9),
            packed_mips: false,
            integer: false,
        }
    }

    fn texel(x: u32, y: u32) -> u32 {
        0x8000_0000 | (x << 16) | (y << 8) | (x ^ y)
    }

    #[test]
    fn a_tiled_8888_texture_untiles_and_swizzles() {
        let (w, h) = (64, 40);
        let mut data = vec![0u8; 64 * 64 * 4];
        for y in 0..h {
            for x in 0..w {
                let off = tiled_2d(x, y, 64, 2) as usize;
                data[off..off + 4].copy_from_slice(&texel(x, y).to_be_bytes());
            }
        }
        let rgba = to_rgba8(&data, &argb_fetch(true, w, h)).expect("8888 decodes");
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        for (x, y) in [(0, 0), (5, 3), (33, 17), (63, 39)] {
            let i = ((y * w + x) * 4) as usize;
            let v = texel(x, y);
            assert_eq!(
                rgba[i..i + 4],
                [(v >> 16) as u8, (v >> 8) as u8, v as u8, (v >> 24) as u8],
                "({x}, {y})"
            );
        }
    }

    #[test]
    fn a_linear_8888_texture_uses_256_byte_rows() {
        let (w, h) = (40, 3);
        let row = 256usize; // 40 * 4 = 160 bytes, padded to 256
        let mut data = vec![0u8; row * h as usize];
        for y in 0..h {
            for x in 0..w {
                let off = y as usize * row + x as usize * 4;
                data[off..off + 4].copy_from_slice(&texel(x, y).to_be_bytes());
            }
        }
        let rgba = to_rgba8(&data, &argb_fetch(false, w, h)).expect("8888 decodes");
        let i = ((2 * w + 39) * 4) as usize;
        let v = texel(39, 2);
        assert_eq!(
            rgba[i..i + 4],
            [(v >> 16) as u8, (v >> 8) as u8, v as u8, 0x80]
        );
    }

    #[test]
    fn a_dxt1_block_decodes_its_two_endpoint_colors() {
        // c0 = pure red, c1 = pure blue (c0 > c1: four-color mode); texel (1, 0) uses index 1.
        let block: [u8; 8] = [0x00, 0xF8, 0x1F, 0x00, 0b0000_0100, 0, 0, 0];
        let t = TextureFetch {
            format: 18,
            endian: 0,
            tiled: false,
            pitch: 4,
            width: 4,
            height: 4,
            dimension: 1,
            swizzle: 1 << 3 | 2 << 6 | 3 << 9,
            ..TextureFetch::default()
        };
        let mut data = vec![0u8; 256];
        data[..8].copy_from_slice(&block);
        let rgba = to_rgba8(&data, &t).expect("DXT1 decodes");
        assert_eq!(rgba[0..4], [255, 0, 0, 255]);
        assert_eq!(rgba[4..8], [0, 0, 255, 255]);
    }

    #[test]
    fn a_packed_base_level_is_read_from_the_mip_tail() {
        // The loading spinner's 128x16 DXT1 gradient: tiled, packed mips, 8in16. Wider than tall,
        // so its base level starts 16 texels (4 blocks) down the tail tile, as in Xenia.
        let t = TextureFetch::decode([0x8100_0002, 0x52, 0x0001_E07F, 0xD10, 0, 0xA00]);
        let red_8in16: [u8; 8] = [0xF8, 0x00, 0x00, 0xF8, 0, 0, 0, 0];
        let mut data = vec![0u8; t.guest_extent().expect("DXT1 extent")];
        let off = tiled_2d(0, 4, 32, 3) as usize;
        data[off..off + 8].copy_from_slice(&red_8in16);
        let rgba = to_rgba8(&data, &t).expect("DXT1 decodes");
        assert_eq!(rgba[0..4], [255, 0, 0, 255]);
    }

    #[test]
    fn a_square_packed_base_level_sits_16_texels_right() {
        let mut t = argb_fetch(true, 16, 16);
        t.packed_mips = true;
        let mut data = vec![0u8; t.guest_extent().expect("8888 extent")];
        let off = tiled_2d(16, 0, 32, 2) as usize;
        data[off..off + 4].copy_from_slice(&texel(0, 0).to_be_bytes());
        let rgba = to_rgba8(&data, &t).expect("8888 decodes");
        assert_eq!(
            rgba[0..4],
            to_rgba8(&texel(0, 0).to_be_bytes(), &argb_fetch(false, 1, 1)).unwrap()[..]
        );
    }

    #[test]
    fn a_565_texture_takes_constant_one_alpha_from_the_swizzle() {
        let t = TextureFetch {
            format: 4,
            endian: 1,
            tiled: false,
            pitch: 32,
            width: 1,
            height: 1,
            dimension: 1,
            swizzle: 2 | 1 << 3 | 5 << 9,
            ..TextureFetch::default()
        };
        // 0xF800 = red in the top five bits (Z), stored big-endian, 8in16 swap.
        let mut data = vec![0u8; 256];
        data[..2].copy_from_slice(&0xF800u16.to_be_bytes());
        let rgba = to_rgba8(&data, &t).expect("565 decodes");
        assert_eq!(rgba, [255, 0, 0, 255]);
    }

    #[test]
    fn k8_chunked_fast_path_matches_per_texel_decode_for_tiled_linear_and_packed() {
        for &(tiled, packed, w, h) in &[
            (true, false, 64u32, 36u32),
            (true, false, 13, 9),
            (true, true, 16, 16),
            (true, true, 32, 16),
            (false, false, 37, 5),
        ] {
            let t = TextureFetch {
                format: 2,
                endian: 0,
                tiled,
                pitch: w.next_multiple_of(32),
                width: w,
                height: h,
                dimension: 1,
                swizzle: (4 << 3) | (5 << 6),
                packed_mips: packed,
                ..TextureFetch::default()
            };
            let ext = t.guest_extent().expect("k8 extent");
            let data: Vec<u8> = (0..ext).map(|i| ((i * 73 + 19) & 0xFF) as u8).collect();
            let fast = to_rgba8(&data, &t).expect("fast k8");
            let mut slow = vec![0u8; (w * h * 4) as usize];
            for_each_block(&data, &t, |(x, _), y, b| {
                if x < w as usize && y < h as usize {
                    slow[(y * w as usize + x) * 4..][..4].copy_from_slice(&swizzle(
                        super::texel(t.format, b),
                        t.swizzle,
                        0,
                        255,
                    ));
                }
            })
            .unwrap();
            assert_eq!(
                fast, slow,
                "mismatch for tiled={tiled} packed={packed} {w}x{h}"
            );
        }
    }
}
