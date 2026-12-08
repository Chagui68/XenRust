use xenrust_cpu::GuestMemory;

/// Xbox 360 EDRAM total size: 10 MiB = 2048 tiles of 80 x 16 32bpp samples (5120 bytes/tile).
pub const EDRAM_TILE_COUNT: usize = 2048;
pub const EDRAM_TILE_WIDTH: usize = 80;
pub const EDRAM_TILE_HEIGHT: usize = 16;
pub const EDRAM_TILE_BYTES: usize = EDRAM_TILE_WIDTH * EDRAM_TILE_HEIGHT * 4; // 5120
pub const EDRAM_TOTAL_BYTES: usize = EDRAM_TILE_COUNT * EDRAM_TILE_BYTES; // 10 MiB

/// Xbox 360 texture / resolve surface color formats (subset used by frontbuffers & D3D9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureFormat {
    A8R8G8B8,
    A2R10G10B10,
    R5G6B5,
    Dxt1,
    Unknown(u8),
}

impl TextureFormat {
    pub const fn from_xenos(code: u8) -> Self {
        match code {
            6 => Self::A8R8G8B8,
            37 => Self::A2R10G10B10,
            4 => Self::R5G6B5,
            18 => Self::Dxt1,
            other => Self::Unknown(other),
        }
    }
}

/// Computes the byte offset inside an Xbox 360 2D tiled texture (`log2_bpp`: 2 = 32bpp, 1 = 16bpp).
/// Implements the standard Xenos 32x32 macro-tile + 8x8 micro-tile address swizzle.
pub const fn xenos_tiled_2d_offset(x: u32, y: u32, pitch_aligned: u32, log2_bpp: u32) -> u32 {
    let macro_x = x >> 5;
    let macro_y = y >> 5;
    let macro_pitch = pitch_aligned >> 5;
    let macro_offset = ((macro_y * macro_pitch + macro_x) << (10 + log2_bpp)) & !0xFFF;
    let micro_x = x & 0x1F;
    let micro_y = y & 0x1F;
    let micro =
        ((micro_y >> 3) << 8) | ((micro_x >> 3) << 6) | ((micro_y & 7) << 3) | (micro_x & 7);
    macro_offset + (micro << log2_bpp)
}

/// Software mirror of Xbox 360 10 MiB EDRAM and resolve helper (Step 6.3).
pub struct Edram {
    pub memory: Vec<u8>,
}

impl Default for Edram {
    fn default() -> Self {
        Self::new()
    }
}

impl Edram {
    pub fn new() -> Self {
        Self {
            memory: vec![0u8; EDRAM_TOTAL_BYTES],
        }
    }

    /// Resolves a rectangular RGBA8 region from circular EDRAM tiles into guest physical RAM.
    pub fn resolve_to_guest(
        &self,
        mem: &GuestMemory,
        tile_base: usize,
        width: usize,
        height: usize,
        dest_phys: u32,
        dest_pitch_px: usize,
    ) {
        let dest_va = mem.physical_to_virtual(dest_phys);
        let pitch_tiles = width.div_ceil(EDRAM_TILE_WIDTH).max(1);
        for y in 0..height {
            let ty = y / EDRAM_TILE_HEIGHT;
            let py = y % EDRAM_TILE_HEIGHT;
            for x in 0..width {
                let tx = x / EDRAM_TILE_WIDTH;
                let px = x % EDRAM_TILE_WIDTH;
                let tile_idx = (tile_base + ty * pitch_tiles + tx) % EDRAM_TILE_COUNT;
                let src_off = tile_idx * EDRAM_TILE_BYTES + (py * EDRAM_TILE_WIDTH + px) * 4;
                let pixel = u32::from_be_bytes([
                    self.memory[src_off],
                    self.memory[src_off + 1],
                    self.memory[src_off + 2],
                    self.memory[src_off + 3],
                ]);
                let dst_off = ((y * dest_pitch_px + x) * 4) as u32;
                mem.write_be_u32(dest_va.wrapping_add(dst_off), pixel);
            }
        }
    }

    /// Resolves a rectangular RGBA8 region from circular EDRAM tiles directly into host RGBA8 bytes.
    pub fn resolve_rgba8(&self, tile_base: usize, width: u32, height: u32) -> Vec<u8> {
        let w = width as usize;
        let h = height as usize;
        let mut rgba = vec![0u8; w * h * 4];
        let pitch_tiles = w.div_ceil(EDRAM_TILE_WIDTH).max(1);
        for y in 0..h {
            let ty = y / EDRAM_TILE_HEIGHT;
            let py = y % EDRAM_TILE_HEIGHT;
            for x in 0..w {
                let tx = x / EDRAM_TILE_WIDTH;
                let px = x % EDRAM_TILE_WIDTH;
                let tile_idx = (tile_base + ty * pitch_tiles + tx) % EDRAM_TILE_COUNT;
                let src = tile_idx * EDRAM_TILE_BYTES + (py * EDRAM_TILE_WIDTH + px) * 4;
                let dst = (y * w + x) * 4;
                rgba[dst] = self.memory[src + 1];
                rgba[dst + 1] = self.memory[src + 2];
                rgba[dst + 2] = self.memory[src + 3];
                rgba[dst + 3] = 0xFF;
            }
        }
        rgba
    }

    /// Reads a linear or tiled `A8R8G8B8` frontbuffer from guest RAM into RGBA8 bytes for `wgpu`.
    pub fn read_frontbuffer_rgba8(
        mem: &GuestMemory,
        frontbuffer_phys: u32,
        width: usize,
        height: usize,
    ) -> Vec<u8> {
        let va = mem.physical_to_virtual(frontbuffer_phys);
        let mut rgba = vec![0u8; width * height * 4];
        for i in 0..(width * height) {
            let argb = mem.read_be_u32(va.wrapping_add((i * 4) as u32));
            rgba[i * 4] = ((argb >> 16) & 0xFF) as u8;
            rgba[i * 4 + 1] = ((argb >> 8) & 0xFF) as u8;
            rgba[i * 4 + 2] = (argb & 0xFF) as u8;
            rgba[i * 4 + 3] = 0xFF;
        }
        rgba
    }
}
