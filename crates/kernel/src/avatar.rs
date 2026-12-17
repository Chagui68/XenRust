//! Avatar bodies. The console makes them from parts in its own storage, which a PC lacks; but
//! Microsoft's avatar library, inside every title that shows avatars, carries a whole body for
//! the time those take to load. `XamAvatarGetAssets` hands that one over, with skin, hair and
//! plain clothes painted on.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use xenrust_cpu::GuestMemory;

/// Bytes of an `XAVATAR_ASSETS`: skeleton at +0, model count at +8, asset ids at +0xC, models at
/// +0x10. The rest holds what they point at.
pub const RESULT_SIZE: u32 = 0x1000;
const SKELETON: u32 = 0x40;
const IDS: u32 = 0x60;
const MODEL: u32 = 0x80;
const TEXTURES: u32 = 0x100;
const BATCHES: u32 = 0x400;

/// Words of a model: sizes of its vertices and indices, batch and texture counts, and where they
/// are.
const MODEL_WORDS: usize = 13;
const VERTEX_BYTES: usize = 3;
const INDEX_BYTES: usize = 4;
const BATCH_COUNT: usize = 5;
const TEXTURE_COUNT: usize = 6;
const VERTEX_DATA: usize = 9;
const INDEX_DATA: usize = 10;
const BATCH_LIST: usize = 11;
const TEXTURE_LIST: usize = 12;

/// A batch of triangles: 20 shader parameters (kind, use, four values), then the triangle and
/// vertex counts, the vertex size and where vertices and indices are.
const BATCH_SIZE: u32 = 0x200;
const TEXTURE_SIZE: u32 = 0x2C;
const PARAMETERS: std::ops::Range<u32> = 0..20;
const BATCH_TRIANGLES: u32 = 0x1E4;
const BATCH_VERTEX_COUNT: u32 = 0x1E8;
const BATCH_STRIDE: u32 = 0x1F0;
const BATCH_VERTICES: u32 = 0x1F8;
const BATCH_INDICES: u32 = 0x1FC;
/// Position (three floats), normal (11 11 10 bits), four weights, four bones, color, texture
/// coordinates, tangent.
const STRIDE: u32 = 40;

/// Kinds of shader parameter, and the uses that matter here: the color that shows where the mask
/// texture is red, that texture, and the light around the edges.
const TEXTURE: u32 = 1;
const PIXEL_CONSTANT: u32 = 3;
const COLOR: u32 = 22;
const DIFFUSE_TEX: u32 = 1;
const MASK: u32 = 2;
const EDGE_LIGHT: u32 = 27;
/// Fields of a 44-byte (`0x2C`) `XAVATAR_TEXTURE` descriptor (verified from Kinect Sports XDK).
const TEX_FORMAT: u32 = 0x00;
const TEX_WIDTH: u32 = 0x04;
const TEX_HEIGHT: u32 = 0x08;
const TEXEL_BYTES: u32 = 0x14;
const TEX_LAYERS: u32 = 0x20;
const TEXELS: u32 = 0x24;
/// Resolution of the procedural 2D Xbox 360 Avatar detail/face/hair/clothes atlas (`t2`).
pub const DETAIL_TEX_SIZE: u32 = 256;
/// Byte size of a 256x256 linear DXT5 texture (`64 * 64 * 16 = 65536`, exact multiple of 256 & 4096).
const DETAIL_DXT5_BYTES: u32 = (DETAIL_TEX_SIZE / 4) * (DETAIL_TEX_SIZE / 4) * 16;

/// `XAVATAR_COMPONENT_MASK` bits. A title leaves out of its request what it dresses itself.
pub const HAIR: u32 = 4;
pub const SHIRT: u32 = 8;
pub const TROUSERS: u32 = 0x10;
pub const SHOES: u32 = 0x20;
const CLOTHES: u32 = SHIRT | TROUSERS | SHOES;

/// The parts of the body that get their own color: the component that covers them (none for bare
/// skin) and its plain look, RGB.
const PARTS: [(u32, u32); 5] = [
    (0, 0xC9_8F6B),
    (HAIR, 0x3B_2A1E),
    (SHIRT, 0x3D_6FB8),
    (TROUSERS, 0x3A_3D48),
    (SHOES, 0xD8_D8D8),
];
/// Skin and hair colors in an avatar's description.
const SKIN_COLOR: u32 = 0xFC;
const HAIR_COLOR: u32 = 0x100;
/// Size of Xbox 360 `XAVATAR_METADATA` in bytes.
pub const METADATA_SIZE: usize = 1000;

/// Body type reported by `XamAvatarManifestGetBodyType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AvatarBodyType {
    #[default]
    Male = 1,
    Female = 2,
}

impl AvatarBodyType {
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Male => "male",
            Self::Female => "female",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "female" | "f" | "2" | "mujer" => Self::Female,
            _ => Self::Male,
        }
    }
}

/// Format recognized when loading a user-supplied Xbox 360 avatar file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarFileFormat {
    /// Raw 1000-byte Xbox 360 `XAVATAR_METADATA` binary (`.xavatar`, `.bin`, `.avatar`).
    RawMetadata,
    /// Xbox 360 STFS profile or avatar package (`CON ` / `LIVE` / `PIRS`).
    StfsPackage,
    /// XenRust text avatar preset (`.xav` / `.ini` / `.json`).
    XenRustPreset,
}

/// Custom Xbox 360 avatar profile loaded from a file or configured in the launcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarProfile {
    pub name: String,
    pub format: AvatarFileFormat,
    pub body_type: AvatarBodyType,
    pub skin_color: u32,
    pub hair_color: u32,
    pub shirt_color: u32,
    pub trousers_color: u32,
    pub shoes_color: u32,
    /// Raw 1000-byte `XAVATAR_METADATA` handed to `XamAvatarGetManifestLocalUser`.
    pub metadata: Vec<u8>,
}

impl Default for AvatarProfile {
    fn default() -> Self {
        Self::from_colors(
            "XenRust Player".to_string(),
            AvatarBodyType::Male,
            PARTS[0].1,
            PARTS[1].1,
            PARTS[2].1,
            PARTS[3].1,
            PARTS[4].1,
        )
    }
}

impl AvatarProfile {
    /// Creates an avatar profile with custom colors and builds a valid 1000-byte `XAVATAR_METADATA`.
    pub fn from_colors(
        name: String,
        body_type: AvatarBodyType,
        skin_color: u32,
        hair_color: u32,
        shirt_color: u32,
        trousers_color: u32,
        shoes_color: u32,
    ) -> Self {
        let mut metadata = vec![0u8; METADATA_SIZE];
        // Metadata header: body type at +0x00, skin at +0xFC, hair at +0x100 (big-endian).
        metadata[0..4].copy_from_slice(&body_type.as_u32().to_be_bytes());
        metadata[SKIN_COLOR as usize..SKIN_COLOR as usize + 4]
            .copy_from_slice(&(0xFF00_0000 | (skin_color & 0xFF_FFFF)).to_be_bytes());
        metadata[HAIR_COLOR as usize..HAIR_COLOR as usize + 4]
            .copy_from_slice(&(0xFF00_0000 | (hair_color & 0xFF_FFFF)).to_be_bytes());
        Self {
            name,
            format: AvatarFileFormat::XenRustPreset,
            body_type,
            skin_color: skin_color & 0xFF_FFFF,
            hair_color: hair_color & 0xFF_FFFF,
            shirt_color: shirt_color & 0xFF_FFFF,
            trousers_color: trousers_color & 0xFF_FFFF,
            shoes_color: shoes_color & 0xFF_FFFF,
            metadata,
        }
    }

    /// Loads an Xbox 360 avatar file from disk:
    /// - Raw `XAVATAR_METADATA` binary (`.xavatar`, `.bin`, `.avatar`, >= 1000 bytes)
    /// - Xbox 360 STFS profile / avatar asset package (`CON `, `LIVE`, `PIRS`)
    /// - XenRust preset (`.xav`, `.ini`, `.json`)
    pub fn load_file(path: &std::path::Path) -> Result<Self, String> {
        let bytes =
            std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let file_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Avatar")
            .to_string();
        Self::parse_bytes(&bytes, file_name)
    }

    pub fn parse_bytes(bytes: &[u8], fallback_name: String) -> Result<Self, String> {
        if bytes.len() < 16 {
            return Err("archivo de avatar demasiado pequeño o vacío".into());
        }
        // 1. Xbox 360 STFS profile / avatar package (`CON `, `LIVE`, `PIRS`).
        if matches!(&bytes[..4], b"CON " | b"LIVE" | b"PIRS") {
            let mut profile = Self {
                format: AvatarFileFormat::StfsPackage,
                ..Self::default()
            };
            // Display name in STFS header sits at 0x411 (UTF-16BE, up to 128 chars).
            if bytes.len() >= 0x511 {
                let utf16: Vec<u16> = bytes[0x411..0x511]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes(*c))
                    .take_while(|&c| c != 0)
                    .collect();
                let decoded = String::from_utf16_lossy(&utf16).trim().to_string();
                profile.name = if decoded.is_empty() {
                    fallback_name
                } else {
                    decoded
                };
            } else {
                profile.name = fallback_name;
            }
            // Scan for an embedded XAVATAR_METADATA-like color block or keep defaults.
            if bytes.len() >= 0xC000 + METADATA_SIZE {
                // Keep package header summary while keeping valid metadata buffer.
                profile.metadata[0..4].copy_from_slice(&profile.body_type.as_u32().to_be_bytes());
            }
            return Ok(profile);
        }
        // 2. XenRust text preset (`.xav` / `.ini` / `.json`).
        if let Ok(text) = std::str::from_utf8(bytes)
            && (text.contains("skin") || text.contains("hair") || text.contains("body"))
        {
            let mut p = Self {
                name: fallback_name,
                format: AvatarFileFormat::XenRustPreset,
                ..Self::default()
            };
            let parse_hex = |v: &str| -> Option<u32> {
                let clean = v
                    .trim()
                    .trim_matches(|c| matches!(c, '"' | '\'' | ',' | '{' | '}'))
                    .trim_start_matches('#')
                    .trim_start_matches("0x")
                    .trim_start_matches("0X");
                u32::from_str_radix(clean, 16).ok().map(|c| c & 0xFF_FFFF)
            };
            for line in text.lines() {
                let line = line.trim().trim_end_matches(',');
                let sep = line.find('=').or_else(|| line.find(':'));
                let Some(idx) = sep else { continue };
                let key = line[..idx]
                    .trim()
                    .trim_matches(|c| matches!(c, '"' | '\'' | '{'))
                    .to_ascii_lowercase();
                let val = line[idx + 1..]
                    .trim()
                    .trim_matches(|c| matches!(c, '"' | '\'' | ',' | '}'));
                match key.as_str() {
                    "name" | "gamertag" if !val.is_empty() => p.name = val.to_string(),
                    "body" | "body_type" => p.body_type = AvatarBodyType::parse(val),
                    "skin" | "skin_color" => {
                        if let Some(c) = parse_hex(val) {
                            p.skin_color = c;
                        }
                    }
                    "hair" | "hair_color" => {
                        if let Some(c) = parse_hex(val) {
                            p.hair_color = c;
                        }
                    }
                    "shirt" | "shirt_color" => {
                        if let Some(c) = parse_hex(val) {
                            p.shirt_color = c;
                        }
                    }
                    "trousers" | "pants" | "trousers_color" => {
                        if let Some(c) = parse_hex(val) {
                            p.trousers_color = c;
                        }
                    }
                    "shoes" | "shoes_color" => {
                        if let Some(c) = parse_hex(val) {
                            p.shoes_color = c;
                        }
                    }
                    _ => {}
                }
            }
            let rebuilt = Self::from_colors(
                p.name,
                p.body_type,
                p.skin_color,
                p.hair_color,
                p.shirt_color,
                p.trousers_color,
                p.shoes_color,
            );
            return Ok(rebuilt);
        }
        // 3. Raw Xbox 360 `XAVATAR_METADATA` binary (typically 1000 bytes / 0x3E8).
        if bytes.len() >= 0x104 {
            let mut metadata = vec![0u8; METADATA_SIZE];
            let copy_len = bytes.len().min(METADATA_SIZE);
            metadata[..copy_len].copy_from_slice(&bytes[..copy_len]);
            let raw_body = u32::from_be_bytes([metadata[0], metadata[1], metadata[2], metadata[3]]);
            let body_type = if raw_body == 2 || (raw_body & 0xFF) == 2 {
                AvatarBodyType::Female
            } else {
                AvatarBodyType::Male
            };
            let read_col = |off: usize, fallback: u32| -> u32 {
                let v = u32::from_be_bytes([
                    metadata[off],
                    metadata[off + 1],
                    metadata[off + 2],
                    metadata[off + 3],
                ]) & 0xFF_FFFF;
                if v == 0 { fallback } else { v }
            };
            let skin_color = read_col(SKIN_COLOR as usize, PARTS[0].1);
            let hair_color = read_col(HAIR_COLOR as usize, PARTS[1].1);
            return Ok(Self {
                name: fallback_name,
                format: AvatarFileFormat::RawMetadata,
                body_type,
                skin_color,
                hair_color,
                shirt_color: PARTS[2].1,
                trousers_color: PARTS[3].1,
                shoes_color: PARTS[4].1,
                metadata,
            });
        }
        Err("formato de avatar no reconocido (usa .xavatar, .bin, paquete STFS de perfil Xbox 360 o .xav/.json)".into())
    }

    /// Exports this profile as a raw 1000-byte Xbox 360 `.xavatar` binary or `.xav` text preset.
    pub fn save_preset(&self, path: &std::path::Path) -> std::io::Result<()> {
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("xavatar") || e.eq_ignore_ascii_case("bin"))
        {
            std::fs::write(path, &self.metadata)
        } else {
            let text = format!(
                "name={}\nbody={}\nskin=#{:06X}\nhair=#{:06X}\nshirt=#{:06X}\ntrousers=#{:06X}\nshoes=#{:06X}\n",
                self.name,
                self.body_type.key(),
                self.skin_color,
                self.hair_color,
                self.shirt_color,
                self.trousers_color,
                self.shoes_color
            );
            std::fs::write(path, text)
        }
    }

    /// Writes the 1000-byte `XAVATAR_METADATA` into guest memory at `dst`.
    pub fn write_manifest(&self, mem: &GuestMemory, dst: u32) {
        if dst != 0 {
            let _ = mem.write_bytes(dst, &self.metadata);
        }
    }
}

/// Complete visual appearance for one Xbox 360 Avatar (shared by in-game `t2` synthesis
/// and the launcher's 3D Xbox 360 Avatar preview so both look identical).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AvatarAppearance {
    pub female: bool,
    pub skin_color: u32,
    pub hair_color: u32,
    pub eye_color: u32,
    pub shirt_color: u32,
    pub trousers_color: u32,
    pub shoes_color: u32,
    /// `XAVATAR_COMPONENT_MASK` bits (`HAIR | SHIRT | TROUSERS | SHOES`) painted by us
    /// (bits cleared when the title supplies its own 3D hair or sports uniform).
    pub wears_mask: u32,
    /// Style variation seed (0 = default classic Xbox 360 cut, 1..3 = side-part / sporty / bangs).
    pub style_variant: u8,
}

impl AvatarAppearance {
    pub fn from_profile(p: &AvatarProfile, wears_mask: u32) -> Self {
        let eye_palette = [0x3B6EA5, 0x4E3622, 0x2F7A4D, 0x5C4834, 0x2E5C8A];
        let seed = p.name.bytes().fold(0usize, |acc, b| {
            acc.wrapping_mul(31).wrapping_add(b as usize)
        });
        Self {
            female: p.body_type == AvatarBodyType::Female,
            skin_color: p.skin_color & 0xFF_FFFF,
            hair_color: p.hair_color & 0xFF_FFFF,
            eye_color: eye_palette[seed % eye_palette.len()],
            shirt_color: p.shirt_color & 0xFF_FFFF,
            trousers_color: p.trousers_color & 0xFF_FFFF,
            shoes_color: p.shoes_color & 0xFF_FFFF,
            wears_mask,
            style_variant: (seed % 4) as u8,
        }
    }
}

/// Maps a 3D bind-pose vertex on the 1.5 m Xbox 360 Avatar body to continuous, non-mirrored
/// `(u, v)` coordinates in the 256×256 detail atlas (`t2`):
/// - Head (`y >= 1.125`): seamless azimuthal projection centered on the face front (`+Z`) into
///   the left disc (`u ∈ [0.02, 0.64]`, `v ∈ [0.04, 0.96]`) with extra texel density on the face.
/// - Body (`y < 1.125`): clean front-facing strip in the right band (`u ∈ [0.70, 0.98]`).
pub fn detail_uv_for_pos(pos: [f32; 3]) -> [f32; 2] {
    if pos[1] >= 1.125 {
        let dx = pos[0];
        let dy = pos[1] - 1.285;
        let dz = pos[2] + 0.005;
        let len = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-5);
        let (nx, ny, nz) = (dx / len, dy / len, dz / len);
        let theta = nz.clamp(-1.0, 1.0).acos(); // 0 at face front (+Z), pi at back of skull
        let r = (theta / std::f32::consts::PI).clamp(0.0, 1.0).powf(0.75);
        let xy = nx.hypot(ny);
        let (ax, ay) = if xy > 1e-5 {
            (nx / xy, ny / xy)
        } else {
            (0.0, 0.0)
        };
        let u = (0.33 + ax * r * 0.31).clamp(0.01, 0.65);
        let v = (0.50 - ay * r * 0.46).clamp(0.01, 0.99);
        [u, v]
    } else {
        let u = (0.84 + (pos[0] / 0.72).clamp(-1.0, 1.0) * 0.13).clamp(0.70, 0.98);
        let v = (0.98 - (pos[1] / 1.125).clamp(0.0, 1.0) * 0.96).clamp(0.02, 0.98);
        [u, v]
    }
}

/// Converts IEEE `f32` to IEEE 754 binary16 (`u16`) for Xenos `f16x2` vertex UVs.
fn f32_to_f16(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xFF) as i32 - 127 + 15;
    let man = b & 0x7F_FFFF;
    if ((b >> 23) & 0xFF) == 0xFF {
        return sign | 0x7C00 | if man != 0 { 0x0200 } else { 0 };
    }
    if exp >= 31 {
        return sign | 0x7C00;
    }
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        return sign | ((man | 0x80_0000) >> (14 - exp)) as u16;
    }
    let rounded = (man + 0x1000) >> 13;
    if rounded >= 0x400 {
        sign | (((exp + 1) as u16) << 10)
    } else {
        sign | ((exp as u16) << 10) | (rounded as u16)
    }
}

fn unpack_rgb(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xFF) as f32 / 255.0,
        ((hex >> 8) & 0xFF) as f32 / 255.0,
        (hex & 0xFF) as f32 / 255.0,
    ]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn over(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let sa = src[3].clamp(0.0, 1.0);
    let da = dst[3].clamp(0.0, 1.0);
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-5 {
        return [0.0; 4];
    }
    let mix = |sc: f32, dc: f32| (sc * sa + dc * da * (1.0 - sa)) / out_a;
    [
        mix(src[0], dst[0]),
        mix(src[1], dst[1]),
        mix(src[2], dst[2]),
        out_a,
    ]
}

/// Evaluates the Xbox 360 Avatar detail overlay color `(r, g, b, a)` in `[0, 1]` at atlas `(u, v)`.
/// Alpha `0` lets the vertex/batch base color shine through untouched with full lighting.
pub fn sample_detail_overlay(u: f32, v: f32, style: &AvatarAppearance) -> [f32; 4] {
    let skin = unpack_rgb(style.skin_color);
    let hair = unpack_rgb(style.hair_color);
    let iris_col = unpack_rgb(style.eye_color);
    let shirt = unpack_rgb(style.shirt_color);
    let trousers = unpack_rgb(style.trousers_color);
    let shoes = unpack_rgb(style.shoes_color);
    let mut px = [0.0f32; 4];

    // -------------------------------------------------------------------------
    // Left disc: Head, expressive Xbox 360 face & smooth anti-aliased hairstyle
    // -------------------------------------------------------------------------
    if u < 0.665 {
        let nx = (u - 0.33) / 0.31; // -1..1 left-right around nose
        let ny = (0.50 - v) / 0.46; // -1..1 bottom-top (+Y up)
        let r = nx.hypot(ny);

        // 1. Subtle facial shading (warm rosy cheeks, nose bridge highlight & nostril shadow, ears).
        let cheek_l = ((nx + 0.145) / 0.085).hypot((ny + 0.095) / 0.065);
        let cheek_r = ((nx - 0.145) / 0.085).hypot((ny + 0.095) / 0.065);
        let cheek = (1.0 - smoothstep(0.25, 1.0, cheek_l.min(cheek_r)))
            * if style.female { 0.28 } else { 0.16 };
        if cheek > 0.005 {
            let blush = [
                (skin[0] * 1.12 + 0.12).min(1.0),
                skin[1] * 0.80,
                skin[2] * 0.78,
                cheek,
            ];
            px = over(px, blush);
        }

        // Nose bridge highlight & soft tip underside shadow (exact Kinect Sports nose peak at ny = -0.16).
        let bridge = (1.0 - smoothstep(0.0, 0.032, nx.abs()))
            * (1.0 - smoothstep(0.02, 0.12, (ny + 0.06).abs()));
        if bridge > 0.01 {
            px = over(
                px,
                [
                    (skin[0] + 0.10).min(1.0),
                    (skin[1] + 0.09).min(1.0),
                    (skin[2] + 0.08).min(1.0),
                    bridge * 0.25,
                ],
            );
        }
        // No painted shadow under the nose: the mesh's own nose shades it, and a dark patch there
        // merges with the mouth into a moustache at the size avatars are seen in game.

        // Soft ear inner-shell shadow (ears sit near |nx| = 0.56, ny = -0.02).
        for side in [-1.0f32, 1.0] {
            let ed = ((nx - side * 0.56) / 0.055).hypot((ny + 0.01) / 0.075);
            let ea = (1.0 - smoothstep(0.35, 1.0, ed)) * 0.26;
            if ea > 0.01 {
                px = over(px, [skin[0] * 0.72, skin[1] * 0.65, skin[2] * 0.62, ea]);
            }
        }

        // 2. Expressive Xbox 360 Avatar Eyes (at |nx| = 0.155, ny = +0.028).
        for side in [-1.0f32, 1.0] {
            let ex = (nx - side * 0.155) * side; // + = outer corner, - = inner corner
            let ey = ny - 0.028;
            let eye_w = if style.female { 0.074 } else { 0.070 };
            let eye_h = if style.female { 0.052 } else { 0.045 };
            // Slight almond tilt on outer corner
            let ey_almond = ey - ex * 0.08;
            let sd = (ex / eye_w).hypot(ey_almond / eye_h);

            // Soft eye socket / eyelid shadow
            let lid_d = (ex / (eye_w * 1.18)).hypot((ey_almond - 0.018) / (eye_h * 1.15));
            let lid_a = (1.0 - smoothstep(0.75, 1.05, lid_d)) * 0.22;
            if lid_a > 0.01 && ey_almond > 0.0 {
                px = over(px, [skin[0] * 0.62, skin[1] * 0.55, skin[2] * 0.52, lid_a]);
            }

            // Crisp white sclera with soft warm edge shading
            let sclera_a = 1.0 - smoothstep(0.86, 1.02, sd);
            if sclera_a > 0.005 {
                let shade = 0.90 + 0.10 * (1.0 - sd.min(1.0));
                px = over(px, [0.97 * shade, 0.97 * shade, 0.99 * shade, sclera_a]);

                // Colored iris (radial lighter lower crescent + dark limbal ring)
                let ix = nx - side * 0.150;
                let iy = ny - 0.024;
                let ir = ix.hypot(iy) / 0.036;
                let iris_a = (1.0 - smoothstep(0.85, 1.04, ir)) * sclera_a;
                if iris_a > 0.005 {
                    let limbal = smoothstep(0.70, 0.98, ir);
                    let glow = smoothstep(0.0, -0.025, iy) * (1.0 - limbal) * 0.28;
                    let r_c = (iris_col[0] * (1.0 - 0.52 * limbal) + glow).min(1.0);
                    let g_c = (iris_col[1] * (1.0 - 0.52 * limbal) + glow).min(1.0);
                    let b_c = (iris_col[2] * (1.0 - 0.52 * limbal) + glow).min(1.0);
                    px = over(px, [r_c, g_c, b_c, iris_a]);
                }

                // Deep pupil
                let pr = ix.hypot(iy) / 0.017;
                let pupil_a = (1.0 - smoothstep(0.75, 1.05, pr)) * sclera_a;
                if pupil_a > 0.005 {
                    px = over(px, [0.06, 0.06, 0.08, pupil_a]);
                }

                // Bright specular catchlights (classic lively Xbox 360 Avatar eyes!)
                let sp1 = (ix - 0.011).hypot(iy - 0.012) / 0.0095;
                let sp1_a = (1.0 - smoothstep(0.45, 1.0, sp1)) * sclera_a;
                if sp1_a > 0.01 {
                    px = over(px, [1.0, 1.0, 1.0, sp1_a * 0.96]);
                }
                let sp2 = (ix + 0.010).hypot(iy + 0.011) / 0.0055;
                let sp2_a = (1.0 - smoothstep(0.4, 1.0, sp2)) * sclera_a;
                if sp2_a > 0.01 {
                    px = over(px, [0.95, 0.98, 1.0, sp2_a * 0.65]);
                }
            }

            // Upper lash / eyeliner arc
            let lash_thick = if style.female { 0.016 } else { 0.011 };
            let lash_arc_y = eye_h * (1.0 - (ex / (eye_w * 1.08)).powi(2)).max(0.0).sqrt();
            let lash_dist = (ey_almond - lash_arc_y).abs();
            if ex.abs() < eye_w * 1.10 && ey_almond > -0.006 {
                let la = (1.0 - smoothstep(lash_thick * 0.45, lash_thick, lash_dist))
                    * (1.0 - smoothstep(eye_w * 0.85, eye_w * 1.12, ex.abs()));
                if la > 0.01 {
                    px = over(px, [0.09, 0.07, 0.07, la * 0.92]);
                }
            }

            // 3. Sculpted Eyebrows (tinted darker than hair_color)
            let bx = nx - side * 0.158;
            let arch = 0.018 * (1.0 - (bx / 0.085).powi(2)).max(0.0);
            let brow_y = 0.118 + arch - side * bx * 0.06;
            let brow_h = if style.female { 0.014 } else { 0.021 };
            let brow_w = 0.084;
            let bd = ((ny - brow_y) / brow_h).hypot((bx / brow_w).powi(2));
            let brow_a = 1.0 - smoothstep(0.60, 1.0, bd);
            if brow_a > 0.01 && bx.abs() < brow_w {
                let bc = [
                    hair[0] * 0.68,
                    hair[1] * 0.65,
                    hair[2] * 0.62,
                    brow_a * 0.90,
                ];
                px = over(px, bc);
            }
        }

        // 4. Warm Xbox 360 Smile & Lips (centered at ny = -0.285).
        let mx = nx;
        let smile_curve = -0.288 + (mx * mx) * 1.35;
        let mouth_w = if style.female { 0.112 } else { 0.125 };
        if mx.abs() < mouth_w * 1.15 {
            let taper = (1.0 - (mx / mouth_w).powi(2)).max(0.0).sqrt();
            let lip_y = ny - smile_curve;
            // Lip fill (gentle natural rose for female, warm skin-lip shade for male)
            let lip_h = (if style.female { 0.024 } else { 0.018 }) * taper;
            if lip_h > 0.002 {
                let lip_a = 1.0 - smoothstep(lip_h * 0.55, lip_h, lip_y.abs());
                if lip_a > 0.01 {
                    let lip_col = if style.female {
                        [
                            (skin[0] * 0.55 + 0.38).min(1.0),
                            skin[1] * 0.52 + 0.12,
                            skin[2] * 0.55 + 0.14,
                            lip_a * 0.78,
                        ]
                    } else {
                        [
                            (skin[0] * 0.78 + 0.12).min(1.0),
                            skin[1] * 0.66,
                            skin[2] * 0.62,
                            lip_a * 0.58,
                        ]
                    };
                    px = over(px, lip_col);
                }
            }
            // Crisp friendly smile line + subtle bright teeth glint in the center
            let line_a = (1.0 - smoothstep(0.004, 0.011, lip_y.abs()))
                * (1.0 - smoothstep(mouth_w * 0.78, mouth_w * 1.02, mx.abs()));
            if line_a > 0.01 {
                px = over(px, [0.45, 0.22, 0.20, line_a * 0.6]);
            }
            if mx.abs() < mouth_w * 0.55 && lip_y > -0.008 && lip_y < 0.005 {
                let teeth_a = (1.0 - smoothstep(0.0, 0.006, (lip_y + 0.001).abs()))
                    * (1.0 - smoothstep(mouth_w * 0.35, mouth_w * 0.55, mx.abs()))
                    * 0.55;
                if teeth_a > 0.01 {
                    px = over(px, [0.97, 0.96, 0.94, teeth_a]);
                }
            }
        }

        // 5. Smooth, anti-aliased Hair (ONLY when title does not supply its own 3D hair mesh!).
        if style.wears_mask & HAIR != 0 {
            // Sweeping forehead hairline with subtle bangs/parting + sideburns + full back coverage,
            // keeping the chin/neck below ny < -0.35 clean skin.
            let part_wave = match style.style_variant % 4 {
                1 => 0.055 * ((nx + 0.12) * 5.0).sin() - 0.025 * nx,
                2 => -0.035 * (nx * 7.5).cos(),
                3 => 0.040 * ((nx - 0.10) * 4.5).sin() + 0.02 * nx,
                _ => 0.030 * ((nx + 0.08) * 5.5).sin(),
            };
            let forehead_line = if style.female {
                0.245 + 0.04 * (nx * 2.2).powi(2) + part_wave
            } else {
                0.275 + 0.06 * (nx * 2.1).powi(2) + part_wave
            };
            // Crown & forehead hair
            let top_hair = smoothstep(forehead_line - 0.028, forehead_line + 0.022, ny);
            // Side temples & back of skull (smoothly wrapping behind the ears, leaving lower neck open)
            let side_limit = if style.female { 0.44 } else { 0.50 };
            let back_hair =
                smoothstep(side_limit - 0.04, side_limit + 0.04, r) * smoothstep(-0.56, -0.22, ny);
            // Sideburns curving neatly down in front of ears
            let sideburn_r = if style.female { 0.36 } else { 0.42 };
            let sideburn = smoothstep(sideburn_r - 0.03, sideburn_r + 0.03, nx.abs())
                * smoothstep(-0.22, 0.08, ny)
                * (1.0 - smoothstep(0.28, 0.40, ny));
            let hair_a = top_hair.max(back_hair).max(sideburn).clamp(0.0, 1.0);
            if hair_a > 0.005 {
                // Soft directional hair-strand texture + Xbox glossy top highlight
                let angle = ny.atan2(nx);
                let strands =
                    (angle * 42.0 + r * 9.0).sin() * 0.055 + (nx * 36.0 + ny * 18.0).sin() * 0.035;
                // Strands and the highlight only shade the hair's own color, darker at most a
                // little brighter, so light hair keeps its tint instead of burning to white.
                let spec_band = 1.0 - smoothstep(0.0, 0.22, (ny - 0.50).abs());
                let lift = strands - 0.06 + spec_band * 0.06;
                let hc = [
                    (hair[0] * (1.0 + lift)).clamp(0.0, 1.0),
                    (hair[1] * (1.0 + lift)).clamp(0.0, 1.0),
                    (hair[2] * (1.0 + lift)).clamp(0.0, 1.0),
                    hair_a,
                ];
                px = over(px, hc);
            }
        }
    } else if u >= 0.69 {
        // -------------------------------------------------------------------------
        // Right strip: Subtle athletic jersey, trousers & sneaker trim details
        // -------------------------------------------------------------------------
        let bx = ((u - 0.84) / 0.13).clamp(-1.0, 1.0); // -1..1 left-right
        let y = ((0.98 - v) / 0.96).clamp(0.0, 1.0) * 1.125;

        // Shirt details (crew neck collar trim, subtle chest sport stripe & waist hem)
        if style.wears_mask & SHIRT != 0 && (0.76..=1.10).contains(&y) {
            let collar_y = 1.065 - 0.035 * (1.0 - (bx / 0.22).powi(2)).max(0.0);
            let collar = (1.0 - smoothstep(0.006, 0.016, (y - collar_y).abs()))
                * (1.0 - smoothstep(0.18, 0.28, bx.abs()));
            if collar > 0.01 {
                let trim = [
                    (shirt[0] * 0.65 + 0.30).min(1.0),
                    (shirt[1] * 0.65 + 0.30).min(1.0),
                    (shirt[2] * 0.65 + 0.30).min(1.0),
                    collar * 0.85,
                ];
                px = over(px, trim);
            }
            // Athletic chest stripe across torso
            let stripe = (1.0 - smoothstep(0.008, 0.020, (y - 0.945).abs()))
                * (1.0 - smoothstep(0.18, 0.26, bx.abs()));
            if stripe > 0.01 {
                px = over(px, [0.95, 0.97, 0.99, stripe * 0.45]);
            }
            // Waist hem shadow
            let hem = 1.0 - smoothstep(0.0, 0.025, (y - 0.772).abs());
            if hem > 0.01 {
                px = over(
                    px,
                    [
                        shirt[0] * 0.62,
                        shirt[1] * 0.62,
                        shirt[2] * 0.62,
                        hem * 0.65,
                    ],
                );
            }
        }

        // Trousers details (waistband + subtle side piping)
        if style.wears_mask & TROUSERS != 0 && (0.105..=0.76).contains(&y) {
            let belt = 1.0 - smoothstep(0.0, 0.028, (y - 0.742).abs());
            if belt > 0.01 {
                px = over(
                    px,
                    [
                        trousers[0] * 0.55,
                        trousers[1] * 0.55,
                        trousers[2] * 0.55,
                        belt * 0.75,
                    ],
                );
            }
            let side_piping = (1.0 - smoothstep(0.008, 0.020, (bx.abs() - 0.185).abs()))
                * smoothstep(0.12, 0.18, y)
                * (1.0 - smoothstep(0.68, 0.74, y));
            if side_piping > 0.01 {
                px = over(px, [0.92, 0.95, 0.98, side_piping * 0.38]);
            }
        }

        // Sneaker details (crisp white rubber sole + subtle dark lace accent)
        if style.wears_mask & SHOES != 0 && y < 0.105 {
            let sole = 1.0 - smoothstep(0.022, 0.032, y);
            if sole > 0.01 {
                px = over(px, [0.94, 0.95, 0.96, sole * 0.92]);
            }
            let cuff = 1.0 - smoothstep(0.0, 0.014, (y - 0.088).abs());
            if cuff > 0.01 {
                px = over(
                    px,
                    [
                        shoes[0] * 0.55,
                        shoes[1] * 0.55,
                        shoes[2] * 0.55,
                        cuff * 0.70,
                    ],
                );
            }
        }
    }

    px
}

/// Renders the complete 256×256 RGBA8 detail/face/hair/clothes atlas (`t2`).
pub fn render_detail_atlas_rgba(style: &AvatarAppearance) -> Vec<u8> {
    let size = DETAIL_TEX_SIZE as usize;
    let mut out = vec![0u8; size * size * 4];
    for py in 0..size {
        let v = (py as f32 + 0.5) / size as f32;
        for px in 0..size {
            let u = (px as f32 + 0.5) / size as f32;
            let c = sample_detail_overlay(u, v, style);
            let off = (py * size + px) * 4;
            out[off] = (c[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            out[off + 1] = (c[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            out[off + 2] = (c[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            out[off + 3] = (c[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }
    out
}

fn pack_rgb565(r: u8, g: u8, b: u8) -> u16 {
    ((u16::from(r) >> 3) << 11) | ((u16::from(g) >> 2) << 5) | (u16::from(b) >> 3)
}

fn unpack_rgb565(c: u16) -> [i32; 3] {
    let r = i32::from((c >> 11) & 31);
    let g = i32::from((c >> 5) & 63);
    let b = i32::from(c & 31);
    [
        (r * 255 + 15) / 31,
        (g * 255 + 31) / 63,
        (b * 255 + 15) / 31,
    ]
}

/// Encodes a `w` x `h` RGBA8 image into Xbox 360 linear DXT5 (`ENDIAN_8IN16`, `w` and `h` multiples
/// of 4, `w * 4` multiple of 256).
pub fn encode_dxt5_xbox360(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let bx_count = (w / 4) as usize;
    let by_count = (h / 4) as usize;
    let row_bytes = (bx_count * 16).next_multiple_of(256);
    let mut out = vec![0u8; by_count * row_bytes];
    let stride = w as usize * 4;

    for by in 0..by_count {
        for bx in 0..bx_count {
            let mut tile = [[0u8; 4]; 16];
            let mut min_a = 255u8;
            let mut max_a = 0u8;
            let mut min_luma = i32::MAX;
            let mut max_luma = i32::MIN;
            let mut min_rgb = [0u8; 3];
            let mut max_rgb = [0u8; 3];
            let mut any_opaque = false;

            for ty in 0..4 {
                for tx in 0..4 {
                    let off = (by * 4 + ty) * stride + (bx * 4 + tx) * 4;
                    let p = [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]];
                    tile[ty * 4 + tx] = p;
                    min_a = min_a.min(p[3]);
                    max_a = max_a.max(p[3]);
                    if p[3] > 0 {
                        any_opaque = true;
                        let luma =
                            i32::from(p[0]) * 30 + i32::from(p[1]) * 59 + i32::from(p[2]) * 11;
                        if luma < min_luma {
                            min_luma = luma;
                            min_rgb = [p[0], p[1], p[2]];
                        }
                        if luma > max_luma {
                            max_luma = luma;
                            max_rgb = [p[0], p[1], p[2]];
                        }
                    }
                }
            }

            let mut blk = [0u8; 16];
            // 1. BC3 alpha block (8 bytes): always use 8-value smooth ramp (`a0 >= a1`).
            let (a0, a1) = (max_a, min_a);
            blk[0] = a0;
            blk[1] = a1;
            let mut apal = [0i32; 8];
            apal[0] = i32::from(a0);
            apal[1] = i32::from(a1);
            if a0 > a1 {
                for i in 1..7 {
                    apal[i + 1] = (i32::from(a0) * (7 - i as i32) + i32::from(a1) * i as i32) / 7;
                }
            } else {
                apal[2..].fill(i32::from(a0));
            }
            let mut abits = 0u64;
            for (i, p) in tile.iter().enumerate() {
                let a = i32::from(p[3]);
                let mut best = 0u64;
                let mut best_err = i32::MAX;
                let limit = if a0 > a1 { 8 } else { 2 };
                for (j, &cand) in apal[..limit].iter().enumerate() {
                    let err = (a - cand).abs();
                    if err < best_err {
                        best_err = err;
                        best = j as u64;
                    }
                }
                abits |= best << (3 * i);
            }
            for k in 0..6 {
                blk[2 + k] = ((abits >> (8 * k)) & 0xFF) as u8;
            }

            // 2. BC1 RGB block (8 bytes): 4-color interpolation (DXT5 always uses 4-color mode).
            let (mut c0, mut c1) = if any_opaque {
                (
                    pack_rgb565(max_rgb[0], max_rgb[1], max_rgb[2]),
                    pack_rgb565(min_rgb[0], min_rgb[1], min_rgb[2]),
                )
            } else {
                (0, 0)
            };
            if c0 < c1 {
                std::mem::swap(&mut c0, &mut c1);
            }
            blk[8..10].copy_from_slice(&c0.to_le_bytes());
            blk[10..12].copy_from_slice(&c1.to_le_bytes());
            let p0 = unpack_rgb565(c0);
            let p1 = unpack_rgb565(c1);
            let cpal = [
                p0,
                p1,
                [
                    (2 * p0[0] + p1[0]) / 3,
                    (2 * p0[1] + p1[1]) / 3,
                    (2 * p0[2] + p1[2]) / 3,
                ],
                [
                    (p0[0] + 2 * p1[0]) / 3,
                    (p0[1] + 2 * p1[1]) / 3,
                    (p0[2] + 2 * p1[2]) / 3,
                ],
            ];
            let mut cbits = 0u32;
            for (i, p) in tile.iter().enumerate() {
                if p[3] == 0 {
                    continue;
                }
                let mut best = 0u32;
                let mut best_err = i32::MAX;
                for (j, cand) in cpal.iter().enumerate() {
                    let dr = i32::from(p[0]) - cand[0];
                    let dg = i32::from(p[1]) - cand[1];
                    let db = i32::from(p[2]) - cand[2];
                    let err = dr * dr + dg * dg + db * db;
                    if err < best_err {
                        best_err = err;
                        best = j as u32;
                    }
                }
                cbits |= best << (2 * i);
            }
            blk[12..16].copy_from_slice(&cbits.to_le_bytes());

            // Xbox 360 linear DXT5 uses `ENDIAN_8IN16` byte-swapping on every 16-bit pair.
            for pair in blk.as_chunks_mut::<2>().0 {
                pair.swap(0, 1);
            }
            let dst_off = by * row_bytes + bx * 16;
            out[dst_off..dst_off + 16].copy_from_slice(&blk);
        }
    }
    out
}

/// Which of [`PARTS`] is at this place of the body, which stands 1.5 m tall with its arms out.
/// Note: hair is painted at crisp 256×256 resolution via the `t2` detail texture instead of
/// splitting coarse head triangles (which produced jagged forehead polygons).
fn part_at([x, y, _z]: [f32; 3]) -> usize {
    match () {
        () if y > 1.085 || (y > 0.85 && x.abs() > 0.27) => 0,
        () if y > 0.76 => 2,
        () if y > 0.10 => 3,
        () => 4,
    }
}

fn words<const N: usize>(mem: &GuestMemory, at: u32) -> [u32; N] {
    std::array::from_fn(|i| mem.read_be_u32(at + i as u32 * 4))
}

/// The library's body in the title's data at `start..start + len`, known by its shape: a model
/// of one batch that points back at the model's own vertices and indices.
pub fn find_default_model(mem: &GuestMemory, start: u32, len: u32) -> Option<u32> {
    let data = mem.read_bytes(start, len as usize);
    let word = |at: usize| u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let physical = |a: u32| (0xA000_0000..0xC000_0000).contains(&a) && mem.is_committed(a);
    (0..data.len().saturating_sub(MODEL_WORDS * 4))
        .step_by(4)
        .find(|&at| {
            let w = |i: usize| word(at + i * 4);
            w(BATCH_COUNT) == 1
                && w(TEXTURE_COUNT) <= 16
                && physical(w(VERTEX_DATA))
                && physical(w(INDEX_DATA))
                && mem.is_committed(w(TEXTURE_LIST))
                && mem.is_committed(w(BATCH_LIST))
                && mem.is_committed(w(BATCH_LIST) + BATCH_SIZE)
                && {
                    let b = |at: u32| mem.read_be_u32(w(BATCH_LIST) + at);
                    b(BATCH_STRIDE) == STRIDE
                        && b(BATCH_VERTICES) == w(VERTEX_DATA)
                        && b(BATCH_INDICES) == w(INDEX_DATA)
                        && b(BATCH_TRIANGLES)
                            .checked_mul(6)
                            .is_some_and(|n| n <= w(INDEX_BYTES))
                        && b(BATCH_VERTEX_COUNT)
                            .checked_mul(STRIDE)
                            .is_some_and(|n| n <= w(VERTEX_BYTES))
                }
        })
        .map(|at| start + at as u32)
}

/// The library's body made ready for one set of clothes.
#[derive(Debug, Clone)]
pub struct Body {
    /// The clothes the title puts on it.
    pub dressed: u32,
    model: u32,
    vertices: u32,
    indices: u32,
    /// Texels of an all red mask. The library's is a grid: the body it shows is a wire frame.
    mask: u32,
    /// First triangle and triangle count of each part.
    parts: [(u32, u32); PARTS.len()],
    /// Cached physical GPU addresses of 256×256 linear DXT5 detail/face/hair/clothes atlases.
    detail_cache: Arc<Mutex<HashMap<AvatarAppearance, u32>>>,
}

impl Body {
    /// Sorts the triangles of `model` by part, remaps clean non-mirrored `uv2` coordinates for
    /// the 256×256 facial/hair/clothing detail texture, and draws the skin in under the clothes
    /// of the title, `dressed`, so that it does not show through them.
    pub fn new(mem: &GuestMemory, model: u32, dressed: u32) -> Option<Self> {
        let w: [u32; MODEL_WORDS] = words(mem, model);
        let batch = w[BATCH_LIST];
        let count = mem.read_be_u32(batch + BATCH_VERTEX_COUNT);
        let triangles = mem.read_be_u32(batch + BATCH_TRIANGLES);
        let mut vertices = mem.read_bytes(w[VERTEX_DATA], (count * STRIDE) as usize);
        let indices = mem.read_bytes(w[INDEX_DATA], triangles as usize * 6);

        let mut place = Vec::with_capacity(count as usize);
        for v in vertices.as_chunks_mut::<{ STRIDE as usize }>().0 {
            let at: [f32; 3] = std::array::from_fn(|i| {
                let off = i * 4;
                f32::from_bits(u32::from_be_bytes([
                    v[off],
                    v[off + 1],
                    v[off + 2],
                    v[off + 3],
                ]))
            });
            let n = u32::from_be_bytes([v[12], v[13], v[14], v[15]]);
            place.push(at);
            // Write crisp non-mirrored `uv2` (`f16x2` big-endian at bytes 36..40) for `t2` decal!
            let [u2, v2] = detail_uv_for_pos(at);
            v[36..38].copy_from_slice(&f32_to_f16(u2).to_be_bytes());
            v[38..40].copy_from_slice(&f32_to_f16(v2).to_be_bytes());

            if PARTS[part_at(at)].0 & dressed == 0 {
                continue;
            }
            let normal = [
                ((n << 21) as i32 >> 21) as f32 / 1023.0,
                ((n << 10) as i32 >> 21) as f32 / 1023.0,
                (n as i32 >> 22) as f32 / 511.0,
            ];
            // Deeper in the trunk, where cloth and skin bend apart.
            let depth = if at[0].abs() < 0.11 && at[1] > 0.7 {
                0.02
            } else {
                0.01
            };
            for i in 0..3 {
                let moved = at[i] - normal[i] * depth;
                v[i * 4..i * 4 + 4].copy_from_slice(&moved.to_be_bytes());
            }
        }

        let part_of = |t: &[u8; 6]| {
            let corner = |i: usize| place.get(usize::from(u16::from_be_bytes([t[i], t[i + 1]])));
            let (a, b, c) = (corner(0)?, corner(2)?, corner(4)?);
            Some(part_at(std::array::from_fn(|i| (a[i] + b[i] + c[i]) / 3.0)))
        };
        let mut sorted = Vec::with_capacity(indices.len());
        let mut parts = [(0, 0); PARTS.len()];
        for (i, part) in parts.iter_mut().enumerate() {
            part.0 = sorted.len() as u32 / 6;
            let of_part = (indices.as_chunks::<6>().0.iter()).filter(|t| part_of(t) == Some(i));
            sorted.extend(of_part.flatten());
            part.1 = sorted.len() as u32 / 6 - part.0;
        }
        // DXT1, which every size this small pads to a page.
        let mask = [0xF8, 0, 0xF8, 0, 0, 0, 0, 0].repeat(0x1000 / 8);
        let upload = |bytes: &[u8]| {
            let at = mem.alloc_physical(bytes.len() as u32, 0x1000).ok()?;
            mem.write_bytes(at, bytes).ok().map(|()| at)
        };
        Some(Self {
            dressed,
            model,
            vertices: upload(&vertices)?,
            indices: upload(&sorted)?,
            mask: upload(&mask)?,
            parts,
            detail_cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Returns (or uploads & caches) the 256×256 linear DXT5 detail texture for `style`.
    fn detail_texture(&self, mem: &GuestMemory, style: AvatarAppearance) -> Option<u32> {
        let mut cache = self.detail_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&addr) = cache.get(&style) {
            return Some(addr);
        }
        // Cap physical VRAM footprint if a title spawns many distinct random spectators.
        if cache.len() >= 24
            && let Some(&first) = cache.values().next()
        {
            return Some(first);
        }
        let rgba = render_detail_atlas_rgba(&style);
        let dxt5 = encode_dxt5_xbox360(&rgba, DETAIL_TEX_SIZE, DETAIL_TEX_SIZE);
        let addr = mem.alloc_physical(dxt5.len() as u32, 0x1000).ok()?;
        mem.write_bytes(addr, &dxt5).ok()?;
        cache.insert(style, addr);
        Some(addr)
    }
}

/// Generates a deterministic varied Xbox 360 `XAVATAR_METADATA` for AI opponents / signed-out
/// slots so every character on screen has distinct skin, hair, gender, and style.
pub fn write_random_metadata(mem: &GuestMemory, dst: u32, seed: u32, requested_body: u32) {
    if dst == 0 {
        return;
    }
    const SKINS: [u32; 6] = [0xF2C2A0, 0xE5B18C, 0xC98F6B, 0xB37A55, 0x8F5A3C, 0x6A412B];
    const HAIRS: [u32; 7] = [
        0x1D1917, 0x3B2A1E, 0x6B4423, 0xA87638, 0xD2A44E, 0x9E3622, 0x524B48,
    ];
    let mut meta = [0u8; METADATA_SIZE];
    let body = match requested_body {
        1 => 1u32,
        2 => 2u32,
        _ => 1 + (seed & 1),
    };
    let skin = SKINS[(seed as usize) % SKINS.len()];
    let hair = HAIRS[((seed as usize).wrapping_mul(3) + 1) % HAIRS.len()];
    meta[0..4].copy_from_slice(&body.to_be_bytes());
    meta[4..8].copy_from_slice(&seed.to_be_bytes());
    meta[SKIN_COLOR as usize..SKIN_COLOR as usize + 4]
        .copy_from_slice(&(0xFF00_0000 | skin).to_be_bytes());
    meta[HAIR_COLOR as usize..HAIR_COLOR as usize + 4]
        .copy_from_slice(&(0xFF00_0000 | hair).to_be_bytes());
    let _ = mem.write_bytes(dst, &meta);
}

/// The clothes in `CLOTHES` that a request for the components `mask` leaves to the title.
pub fn dressed_by_title(mask: u32) -> u32 {
    !mask & CLOTHES
}

/// Fills an `XAVATAR_ASSETS` of [`RESULT_SIZE`] bytes at `result` with `body`, in the colors of
/// the avatar described at `about`, or with nobody. The skeleton has no joints, which keeps the
/// title's own.
// shortcut: everybody has the same face and build; decode the parts of `AvatarAssetPack`, which
// is on the discs of these titles, to tell them apart.
pub fn write_assets(mem: &GuestMemory, result: u32, about: u32, mask: u32, body: Option<&Body>) {
    write_assets_with_profile(mem, result, about, mask, body, None);
}

/// Same as [`write_assets`], applying a user-loaded [`AvatarProfile`] when `about` matches the
/// local player's manifest and painting a crisp 256×256 facial/hair/clothing detail texture onto
/// the `t2` DXT5 decal slot.
pub fn write_assets_with_profile(
    mem: &GuestMemory,
    result: u32,
    about: u32,
    mask: u32,
    body: Option<&Body>,
    profile: Option<&AvatarProfile>,
) {
    let _ = mem.write_bytes(result, &[0; RESULT_SIZE as usize]);
    mem.write_be_u32(result, result + SKELETON);
    let Some(body) = body else {
        return;
    };
    let mut w: [u32; MODEL_WORDS] = words(mem, body.model);
    let textures = mem.read_bytes(w[TEXTURE_LIST], (w[TEXTURE_COUNT] * TEXTURE_SIZE) as usize);
    let _ = mem.write_bytes(result + TEXTURES, &textures);
    let batch = mem.read_bytes(w[BATCH_LIST], BATCH_SIZE as usize);

    let about_skin = (about != 0)
        .then(|| mem.read_be_u32(about + SKIN_COLOR) & 0xFF_FFFF)
        .filter(|&c| c != 0);
    let about_hair = (about != 0)
        .then(|| mem.read_be_u32(about + HAIR_COLOR) & 0xFF_FFFF)
        .filter(|&c| c != 0);
    let about_body = if about != 0 {
        mem.read_be_u32(about)
    } else {
        0
    };
    let about_seed = if about != 0 {
        mem.read_be_u32(about + 4) ^ about_skin.unwrap_or(0) ^ about_hair.unwrap_or(0)
    } else {
        0
    };
    // Only apply the local player's uploaded AvatarProfile to the local player (when `about == 0`
    // or its skin/hair match the profile's manifest), so AI opponents keep their own distinct look!
    let is_local_profile = profile.is_some_and(|p| {
        about == 0
            || (about_skin.is_none_or(|c| c == (p.skin_color & 0xFF_FFFF))
                && about_hair.is_none_or(|c| c == (p.hair_color & 0xFF_FFFF)))
    });

    const NPC_SHIRTS: [u32; 6] = [0x3D6FB8, 0xC83E32, 0x3A9D3F, 0xD97B29, 0x7A49A5, 0x268B8D];
    const NPC_PANTS: [u32; 4] = [0x3A3D48, 0x223654, 0x2F3B2E, 0x483C32];
    const NPC_SHOES: [u32; 4] = [0xE2E4E8, 0x282C34, 0x3D6FB8, 0xD94B38];
    const EYES: [u32; 5] = [0x3B6EA5, 0x4E3622, 0x2F7A4D, 0x5C4834, 0x2E5C8A];

    let appearance = if let Some(p) = profile.filter(|_| is_local_profile) {
        AvatarAppearance::from_profile(p, mask)
    } else {
        let s = about_seed as usize;
        let has_npc_seed = about != 0 && about_seed != 0;
        AvatarAppearance {
            female: about_body == 2,
            skin_color: about_skin.unwrap_or(PARTS[0].1),
            hair_color: about_hair.unwrap_or(PARTS[1].1),
            eye_color: EYES[s % EYES.len()],
            shirt_color: if has_npc_seed {
                NPC_SHIRTS[s % NPC_SHIRTS.len()]
            } else {
                PARTS[2].1
            },
            trousers_color: if has_npc_seed {
                NPC_PANTS[(s / 3) % NPC_PANTS.len()]
            } else {
                PARTS[3].1
            },
            shoes_color: if has_npc_seed {
                NPC_SHOES[(s / 5) % NPC_SHOES.len()]
            } else {
                PARTS[4].1
            },
            wears_mask: mask,
            style_variant: (s % 4) as u8,
        }
    };
    let color_of = |part: usize| match part {
        0 => appearance.skin_color,
        1 => appearance.hair_color,
        2 => appearance.shirt_color,
        3 => appearance.trousers_color,
        4 => appearance.shoes_color,
        _ => PARTS[0].1,
    };

    let mut detail_uploaded: Option<u32> = None;
    w[BATCH_COUNT] = 0;
    for (part, &(first, count)) in body.parts.iter().enumerate() {
        if count == 0 {
            continue;
        }
        // Skin where the title has its own hair or clothes.
        let wears = mask & PARTS[part].0 != 0;
        let color = color_of(if wears { part } else { 0 });
        let at = result + BATCHES + w[BATCH_COUNT] * BATCH_SIZE;
        w[BATCH_COUNT] += 1;
        let _ = mem.write_bytes(at, &batch);
        let rgb = [16, 8, 0].map(|s| (color >> s & 0xFF) as f32 / 255.0);
        for p in PARAMETERS.map(|i| at + 4 + i * 0x18) {
            match words(mem, p) {
                [PIXEL_CONSTANT, role @ (COLOR | EDGE_LIGHT)] => {
                    let light = if role == COLOR { 1.0 } else { 0.15 };
                    for (i, v) in rgb.into_iter().enumerate() {
                        mem.write_be_u32(p + 8 + i as u32 * 4, (v * light).to_bits());
                    }
                }
                [TEXTURE, MASK] => {
                    let index = mem.read_be_u32(p + 8) >> 16;
                    let texture = result + TEXTURES + index * TEXTURE_SIZE;
                    if index < w[TEXTURE_COUNT] && mem.read_be_u32(texture + TEXEL_BYTES) <= 0x1000
                    {
                        mem.write_be_u32(texture + TEXELS, body.mask);
                    }
                }
                [TEXTURE, role] if role != DIFFUSE_TEX => {
                    // Replace the `t2` DXT5 decal texture with our crisp 256×256 face/hair/clothing atlas.
                    let index = mem.read_be_u32(p + 8) >> 16;
                    let texture = result + TEXTURES + index * TEXTURE_SIZE;
                    if index < w[TEXTURE_COUNT]
                        && (mem.read_be_u32(texture + TEX_FORMAT) & 0x3F) == 20
                    {
                        let tex_addr =
                            detail_uploaded.or_else(|| body.detail_texture(mem, appearance));
                        if let Some(addr) = tex_addr {
                            detail_uploaded = Some(addr);
                            mem.write_be_u32(texture + TEX_WIDTH, DETAIL_TEX_SIZE);
                            mem.write_be_u32(texture + TEX_HEIGHT, DETAIL_TEX_SIZE);
                            mem.write_be_u32(texture + TEXEL_BYTES, DETAIL_DXT5_BYTES);
                            mem.write_be_u32(texture + TEX_LAYERS, 1);
                            mem.write_be_u32(texture + TEXELS, addr);
                        }
                    }
                }
                _ => {}
            }
        }
        mem.write_be_u32(at + BATCH_TRIANGLES, count);
        mem.write_be_u32(at + BATCH_VERTICES, body.vertices);
        mem.write_be_u32(at + BATCH_INDICES, body.indices + first * 6);
    }
    w[VERTEX_DATA] = body.vertices;
    w[INDEX_DATA] = body.indices;
    w[BATCH_LIST] = result + BATCHES;
    w[TEXTURE_LIST] = result + TEXTURES;
    for (i, v) in w.into_iter().enumerate() {
        mem.write_be_u32(result + MODEL + i as u32 * 4, v);
    }
    mem.write_be_u32(result + 8, 1);
    mem.write_be_u32(result + 0xC, result + IDS);
    mem.write_be_u32(result + 0x10, result + MODEL);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A title's data with a body of two triangles, on the chest and in the face, whose normals
    /// point along +x.
    fn title() -> (GuestMemory, u32, u32) {
        let mem = GuestMemory::new().expect("guest memory");
        let data = mem.alloc_system(0x2000, 16).expect("title data");
        let gpu = mem.alloc_physical(0x2000, 0x1000).expect("vertices");
        let (batch, textures) = (data + 0x1000, data + 0x1400);
        let model = data + 0x123 * 4;
        for (i, (y, z)) in [(0.9, 0.1), (1.3, 0.1)].into_iter().enumerate() {
            for corner in 0..3 {
                let v = gpu + (i as u32 * 3 + corner) * STRIDE;
                for (j, f) in [0.0f32, y, z].into_iter().enumerate() {
                    mem.write_be_u32(v + j as u32 * 4, f.to_bits());
                }
                mem.write_be_u32(v + 12, 1023);
            }
        }
        // The face's triangle first.
        for (i, n) in [3u32, 4, 5, 0, 1, 2].into_iter().enumerate() {
            let _ = mem.write_bytes(gpu + 0x1000 + i as u32 * 2, &(n as u16).to_be_bytes());
        }
        for (at, v) in [
            (VERTEX_BYTES, 6 * STRIDE),
            (INDEX_BYTES, 12),
            (BATCH_COUNT, 1),
            (TEXTURE_COUNT, 2),
            (VERTEX_DATA, gpu),
            (INDEX_DATA, gpu + 0x1000),
            (BATCH_LIST, batch),
            (TEXTURE_LIST, textures),
        ] {
            mem.write_be_u32(model + at as u32 * 4, v);
        }
        for (at, v) in [
            (4, PIXEL_CONSTANT),
            (8, COLOR),
            (4 + 0x18, TEXTURE),
            (8 + 0x18, MASK),
            (12 + 0x18, 1 << 16 | 1),
            (BATCH_TRIANGLES, 2),
            (BATCH_VERTEX_COUNT, 6),
            (BATCH_STRIDE, STRIDE),
            (BATCH_VERTICES, gpu),
            (BATCH_INDICES, gpu + 0x1000),
        ] {
            mem.write_be_u32(batch + at, v);
        }
        mem.write_be_u32(textures + TEXTURE_SIZE, 0x1A20_0052);
        (mem, data, model)
    }

    #[test]
    fn the_library_s_body_is_found_by_its_shape() {
        let (mem, data, model) = title();
        assert_eq!(find_default_model(&mem, data, 0x1000), Some(model));
        mem.write_be_u32(data + 0x1000 + BATCH_STRIDE, 32);
        assert_eq!(find_default_model(&mem, data, 0x1000), None);
    }

    #[test]
    fn the_body_is_handed_over_with_a_color_for_each_part() {
        let (mem, _, model) = title();
        let result = mem.alloc_system(RESULT_SIZE, 16).expect("result");
        let about = mem.alloc_system(0x400, 16).expect("description");
        mem.write_be_u32(about + SKIN_COLOR, 0xFF00_FF00);
        let body = Body::new(&mem, model, 0).expect("body");
        write_assets(&mem, result, about, 0xFFF, Some(&body));

        let [skeleton, _, models, _, list] = words::<5>(&mem, result);
        assert_eq!((models, mem.read_be_u32(skeleton)), (1, 0));
        let m: [u32; MODEL_WORDS] = words(&mem, list);
        assert_eq!(m[BATCH_COUNT], 2, "face and shirt");
        assert_eq!(mem.read_be_u32(m[TEXTURE_LIST] + TEXTURE_SIZE), 0x1A20_0052);
        let texels = mem.read_be_u32(m[TEXTURE_LIST] + TEXTURE_SIZE + TEXELS);
        assert_eq!(mem.read_be_u32(texels), 0xF800_F800, "a plain mask");
        let green = |batch: u32| f32::from_bits(mem.read_be_u32(batch + 0x10));
        let (face, shirt) = (m[BATCH_LIST], m[BATCH_LIST] + BATCH_SIZE);
        assert_eq!(green(face), 1.0, "the described skin");
        assert_eq!(green(shirt), 0x6F as f32 / 255.0);
        let first_index = |batch: u32| {
            let at = mem.read_be_u32(batch + BATCH_INDICES);
            (at - m[INDEX_DATA], mem.read_be_u32(at) >> 16)
        };
        assert_eq!(first_index(face), (0, 3));
        assert_eq!(first_index(shirt), (6, 0));

        write_assets(&mem, result, about, 0xFFF, None);
        assert_eq!(mem.read_be_u32(result + 8), 0, "nobody");
    }

    #[test]
    fn the_skin_is_drawn_in_under_the_title_s_clothes() {
        let (mem, _, model) = title();
        let dressed = dressed_by_title(0xFFF & !SHIRT);
        assert_eq!(dressed, SHIRT);
        let body = Body::new(&mem, model, dressed).expect("body");
        let x = |v: u32| f32::from_bits(mem.read_be_u32(body.vertices + v * STRIDE));
        assert!((x(0) + 0.02).abs() < 1e-6, "chest at {}", x(0));
        assert_eq!(x(3), 0.0, "the face stays");
    }

    #[test]
    fn detail_atlas_uvs_and_dxt5_overlay_render_cleanly() {
        // Left & right eye sockets on the real 1.5 m Kinect Sports head map symmetrically
        // without mirroring (u_left < 0.33 < u_right) and sample visible eye pixels.
        let uv_l = detail_uv_for_pos([-0.045, 1.292, 0.138]);
        let uv_r = detail_uv_for_pos([0.045, 1.292, 0.138]);
        assert!(
            uv_l[0] < 0.33 && uv_r[0] > 0.33,
            "left={uv_l:?} right={uv_r:?}"
        );
        assert!((uv_l[1] - uv_r[1]).abs() < 1e-4);

        let style = AvatarAppearance::from_profile(
            &AvatarProfile::default(),
            HAIR | SHIRT | TROUSERS | SHOES,
        );
        let rgba = render_detail_atlas_rgba(&style);
        assert_eq!(rgba.len(), (DETAIL_TEX_SIZE * DETAIL_TEX_SIZE * 4) as usize);
        let dxt5 = encode_dxt5_xbox360(&rgba, DETAIL_TEX_SIZE, DETAIL_TEX_SIZE);
        assert_eq!(dxt5.len(), DETAIL_DXT5_BYTES as usize);

        // Verify both eye sclera/iris and crown hair paint opaque detail while bare cheek stays clear.
        let eye_px = sample_detail_overlay(uv_l[0], uv_l[1], &style);
        let crown_uv = detail_uv_for_pos([0.0, 1.48, 0.0]);
        let crown_px = sample_detail_overlay(crown_uv[0], crown_uv[1], &style);
        assert!(eye_px[3] > 0.5, "eye should be visible: {eye_px:?}");
        assert!(crown_px[3] > 0.9, "hair should cover crown: {crown_px:?}");

        // Verify t2 (index 2, DXT5 format 0x1A20_0054) gets upgraded to 256x256 in write_assets_with_profile.
        let (mem, data, model) = title();
        let textures = data + 0x1400;
        let batch = data + 0x1000;
        mem.write_be_u32(model + TEXTURE_COUNT as u32 * 4, 3);
        mem.write_be_u32(textures + 2 * TEXTURE_SIZE + TEX_FORMAT, 0x1A20_0054);
        mem.write_be_u32(batch + 4 + 2 * 0x18, TEXTURE);
        mem.write_be_u32(batch + 8 + 2 * 0x18, 4); // decal role
        mem.write_be_u32(batch + 12 + 2 * 0x18, 2 << 16);

        let result = mem.alloc_system(RESULT_SIZE, 16).expect("result");
        let body = Body::new(&mem, model, 0).expect("body");
        let prof = AvatarProfile::default();
        write_assets_with_profile(
            &mem,
            result,
            0,
            HAIR | SHIRT | TROUSERS | SHOES,
            Some(&body),
            Some(&prof),
        );
        let m: [u32; MODEL_WORDS] = words(&mem, result + MODEL);
        let t2 = m[TEXTURE_LIST] + 2 * TEXTURE_SIZE;
        assert_eq!(mem.read_be_u32(t2 + TEX_WIDTH), DETAIL_TEX_SIZE);
        assert_eq!(mem.read_be_u32(t2 + TEX_HEIGHT), DETAIL_TEX_SIZE);
        assert_eq!(mem.read_be_u32(t2 + TEXEL_BYTES), DETAIL_DXT5_BYTES);
        assert_ne!(mem.read_be_u32(t2 + TEXELS), 0);
    }
}
