//! Avatar bodies. The console makes them from parts in its own storage, which a PC lacks; but
//! Microsoft's avatar library, inside every title that shows avatars, carries a whole body for
//! the time those take to load. `XamAvatarGetAssets` hands that one over, with skin, hair and
//! plain clothes painted on.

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
const MASK: u32 = 2;
const EDGE_LIGHT: u32 = 27;
/// Bytes and place of a texture's texels in its description.
const TEXEL_BYTES: u32 = 0x14;
const TEXELS: u32 = 0x24;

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

/// Which of [`PARTS`] is at this place of the body, which stands 1.5 m tall with its arms out.
fn part_at([x, y, z]: [f32; 3]) -> usize {
    match () {
        () if y > 1.41 || (y > 1.24 && z < -0.015) => 1,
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
#[derive(Debug, Clone, Copy)]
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
}

impl Body {
    /// Sorts the triangles of `model` by part, and draws the skin in under the clothes of the
    /// title, `dressed`, so that it does not show through them.
    pub fn new(mem: &GuestMemory, model: u32, dressed: u32) -> Option<Self> {
        let w: [u32; MODEL_WORDS] = words(mem, model);
        let batch = w[BATCH_LIST];
        let count = mem.read_be_u32(batch + BATCH_VERTEX_COUNT);
        let triangles = mem.read_be_u32(batch + BATCH_TRIANGLES);
        let mut vertices = mem.read_bytes(w[VERTEX_DATA], (count * STRIDE) as usize);
        let indices = mem.read_bytes(w[INDEX_DATA], triangles as usize * 6);

        let mut place = Vec::with_capacity(count as usize);
        for v in vertices.as_chunks_mut::<{ STRIDE as usize }>().0 {
            let word = |i: usize| u32::from_be_bytes([v[i], v[i + 1], v[i + 2], v[i + 3]]);
            let at: [f32; 3] = std::array::from_fn(|i| f32::from_bits(word(i * 4)));
            place.push(at);
            if PARTS[part_at(at)].0 & dressed == 0 {
                continue;
            }
            let n = word(12);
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
        })
    }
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
    let _ = mem.write_bytes(result, &[0; RESULT_SIZE as usize]);
    mem.write_be_u32(result, result + SKELETON);
    let Some(body) = body else {
        return;
    };
    let mut w: [u32; MODEL_WORDS] = words(mem, body.model);
    let textures = mem.read_bytes(w[TEXTURE_LIST], (w[TEXTURE_COUNT] * TEXTURE_SIZE) as usize);
    let _ = mem.write_bytes(result + TEXTURES, &textures);
    let batch = mem.read_bytes(w[BATCH_LIST], BATCH_SIZE as usize);
    let color_of = |part: usize| {
        let described = match part {
            0 => SKIN_COLOR,
            1 => HAIR_COLOR,
            _ => return PARTS[part].1,
        };
        match about {
            0 => PARTS[part].1,
            _ => Some(mem.read_be_u32(about + described) & 0xFF_FFFF)
                .filter(|&c| c != 0)
                .unwrap_or(PARTS[part].1),
        }
    };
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
}
