//! Interactive 3D Xbox 360 Avatar preview renderer for the XenRust launcher.
//!
//! Follows the exact 1.50 m coordinate structure, bone hierarchy, and 256×256 facial/hair/clothing
//! detail atlas of the original Kinect Sports `XAVATAR_MODEL`:
//! - At runtime, loads the real 2,252-vertex / 3,258-triangle `XAVATAR_MODEL` from the user's
//!   local game dump or runtime cache (zero copyrighted assets in git), posing the arms out of
//!   T-pose into a relaxed Xbox 360 Dashboard stance via 4-bone Linear Blend Skinning.
//! - When no Kinect Sports model files are present locally, falls back to a structurally matching
//!   1.50 m parametric 3D Xbox 360 Avatar mesh with identical proportions and UVs.

use std::path::{Path, PathBuf};

use eframe::egui::ColorImage;
use xenrust_kernel::avatar::{
    AvatarAppearance, DETAIL_TEX_SIZE, HAIR, SHIRT, SHOES, TROUSERS, detail_uv_for_pos,
    render_detail_atlas_rgba,
};

/// One vertex of the 3D Xbox 360 Avatar mesh (matching `XAVATAR_MODEL`'s 40-byte vertex format).
#[derive(Debug, Clone, Copy)]
pub struct AvatarVertex {
    pub bind_pos: [f32; 3],
    pub normal: [f32; 3],
    pub weights: [u8; 4],
    pub bones: [u8; 4],
}

/// Loaded 3D Xbox 360 Avatar mesh (either original Kinect Sports `XAVATAR_MODEL` or fallback).
#[derive(Debug, Clone)]
pub struct AvatarMesh {
    pub verts: Vec<AvatarVertex>,
    pub tris: Vec<[u16; 3]>,
    pub from_original: bool,
    pub source_label: String,
}

impl AvatarMesh {
    /// Searches the given directories for a local `XAVATAR_MODEL` (`avatar_model_cache.bin` or
    /// `mesh_vb.npy` + `mesh_ib.npy`), falling back to a structurally identical 1.50 m 3D mesh.
    pub fn load_from_dirs(dirs: &[PathBuf]) -> Self {
        for dir in dirs {
            if let Some(m) = Self::try_load_cache(&dir.join("avatar_model_cache.bin")) {
                return m;
            }
            if let Some(m) = Self::try_load_npy(&dir.join("mesh_vb.npy"), &dir.join("mesh_ib.npy"))
            {
                return m;
            }
        }
        Self::build_parametric_xbox360()
    }

    /// Reads our cached `XAVM` binary (`b"XAVM"`, u32 nverts, u32 ntris, 40B BE verts, u16 BE tris).
    fn try_load_cache(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        if bytes.len() < 12 || &bytes[0..4] != b"XAVM" {
            return None;
        }
        let nverts = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
        let ntris = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
        let vb_end = 12usize.checked_add(nverts.checked_mul(40)?)?;
        let ib_end = vb_end.checked_add(ntris.checked_mul(6)?)?;
        if bytes.len() < ib_end || nverts == 0 || ntris == 0 {
            return None;
        }
        Self::from_raw_xavatar(&bytes[12..vb_end], &bytes[vb_end..ib_end])
    }

    /// Reads raw Kinect Sports `XAVATAR_MODEL` NumPy dumps (`mesh_vb.npy` & `mesh_ib.npy`).
    fn try_load_npy(vb_path: &Path, ib_path: &Path) -> Option<Self> {
        let vb_file = std::fs::read(vb_path).ok()?;
        let ib_file = std::fs::read(ib_path).ok()?;
        let vb_raw = strip_npy_header(&vb_file)?;
        let ib_raw = strip_npy_header(&ib_file)?;
        Self::from_raw_xavatar(vb_raw, ib_raw)
    }

    /// Parses raw big-endian Xbox 360 `XAVATAR_MODEL` 40-byte vertices and big-endian u16 indices.
    pub fn from_raw_xavatar(vb: &[u8], ib: &[u8]) -> Option<Self> {
        let nverts = vb.len() / 40;
        let ntris = ib.len() / 6;
        if nverts < 100 || ntris < 100 {
            return None;
        }
        let mut verts = Vec::with_capacity(nverts);
        for i in 0..nverts {
            let v = &vb[i * 40..i * 40 + 40];
            let f = |off: usize| {
                f32::from_bits(u32::from_be_bytes(v[off..off + 4].try_into().unwrap()))
            };
            let bind_pos = [f(0), f(4), f(8)];
            let n = u32::from_be_bytes(v[12..16].try_into().unwrap());
            let mut normal = [
                ((n << 21) as i32 >> 21) as f32 / 1023.0,
                ((n << 10) as i32 >> 21) as f32 / 1023.0,
                (n as i32 >> 22) as f32 / 511.0,
            ];
            let nl = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
            if nl > 1e-5 {
                normal = [normal[0] / nl, normal[1] / nl, normal[2] / nl];
            } else {
                normal = [0.0, 0.0, 1.0];
            }
            // Big-endian packed u8x4 weights (+16..20) and bone indices (+20..24).
            let weights = [v[16], v[17], v[18], v[19]];
            let bones = [v[20], v[21], v[22], v[23]];
            verts.push(AvatarVertex {
                bind_pos,
                normal,
                weights,
                bones,
            });
        }
        let mut tris = Vec::with_capacity(ntris);
        for i in 0..ntris {
            let t = &ib[i * 6..i * 6 + 6];
            let a = u16::from_be_bytes([t[0], t[1]]);
            let b = u16::from_be_bytes([t[2], t[3]]);
            let c = u16::from_be_bytes([t[4], t[5]]);
            if usize::from(a) < nverts && usize::from(b) < nverts && usize::from(c) < nverts {
                tris.push([a, b, c]);
            }
        }
        if tris.is_empty() {
            return None;
        }
        Some(Self {
            source_label: format!(
                "Kinect Sports XAVATAR_MODEL ({} verts · {} tris)",
                verts.len(),
                tris.len()
            ),
            verts,
            tris,
            from_original: true,
        })
    }

    /// Builds a clean 1.50 m parametric 3D Xbox 360 Avatar mesh matching the exact Kinect Sports
    /// `XAVATAR_MODEL` proportions (`y = 0.00..1.497`, large expressive head with nose/ears,
    /// tapered torso, relaxed arms & hands, legs, and sneakers) when no game dump is present.
    pub fn build_parametric_xbox360() -> Self {
        let mut verts = Vec::new();
        let mut tris = Vec::new();

        let add_ellipsoid = |verts: &mut Vec<AvatarVertex>,
                             tris: &mut Vec<[u16; 3]>,
                             center: [f32; 3],
                             radii: [f32; 3],
                             rings: usize,
                             segs: usize,
                             bone: u8,
                             sculpt: &dyn Fn([f32; 3]) -> [f32; 3]| {
            let base = verts.len() as u16;
            for r in 0..=rings {
                let phi = std::f32::consts::PI * (r as f32 / rings as f32);
                let sp = phi.sin();
                let cp = phi.cos();
                for s in 0..=segs {
                    let th = std::f32::consts::TAU * (s as f32 / segs as f32);
                    let lx = sp * th.sin();
                    let ly = cp;
                    let lz = sp * th.cos();
                    let raw = [
                        center[0] + lx * radii[0],
                        center[1] + ly * radii[1],
                        center[2] + lz * radii[2],
                    ];
                    let pos = sculpt(raw);
                    let nx = lx / radii[0].max(1e-4);
                    let ny = ly / radii[1].max(1e-4);
                    let nz = lz / radii[2].max(1e-4);
                    let nl = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-5);
                    verts.push(AvatarVertex {
                        bind_pos: pos,
                        normal: [nx / nl, ny / nl, nz / nl],
                        weights: [0, 0, 0, 255],
                        bones: [0, 0, 0, bone],
                    });
                }
            }
            let stride = (segs + 1) as u16;
            for r in 0..rings as u16 {
                for s in 0..segs as u16 {
                    let i0 = base + r * stride + s;
                    let i1 = i0 + 1;
                    let i2 = i0 + stride;
                    let i3 = i2 + 1;
                    tris.push([i0, i2, i1]);
                    tris.push([i1, i2, i3]);
                }
            }
        };

        // 1. Stylized Xbox 360 Head (`y: 1.13..1.497`, sculpted jaw taper & protruding nose!).
        add_ellipsoid(
            &mut verts,
            &mut tris,
            [0.0, 1.312, -0.004],
            [0.142, 0.184, 0.156],
            22,
            28,
            19,
            &|mut p| {
                // Slightly narrower chin below y=1.22, matching Kinect Sports head profile.
                if p[1] < 1.24 {
                    let t = ((1.24 - p[1]) / 0.12).clamp(0.0, 1.0);
                    p[0] *= 1.0 - 0.28 * t;
                }
                // Protruding nose peak around (0, 1.235, +0.167).
                let nd = (p[0] / 0.028).hypot((p[1] - 1.235) / 0.032);
                if p[2] > 0.06 && nd < 1.0 {
                    let bump = (1.0 - nd * nd).powi(2) * 0.028;
                    p[2] += bump;
                }
                p
            },
        );
        // Ears (`x = ±0.140, y = 1.280`).
        for side in [-1.0f32, 1.0] {
            add_ellipsoid(
                &mut verts,
                &mut tris,
                [side * 0.136, 1.278, -0.008],
                [0.022, 0.038, 0.026],
                8,
                10,
                19,
                &|p| p,
            );
        }
        // Neck (`y = 1.07..1.15`).
        add_ellipsoid(
            &mut verts,
            &mut tris,
            [0.0, 1.115, -0.005],
            [0.048, 0.062, 0.048],
            8,
            14,
            18,
            &|p| p,
        );
        // Torso / Shirt (`y = 0.75..1.08`).
        add_ellipsoid(
            &mut verts,
            &mut tris,
            [0.0, 0.915, -0.004],
            [0.134, 0.175, 0.088],
            14,
            20,
            4,
            &|mut p| {
                if p[1] > 0.96 {
                    let t = ((p[1] - 0.96) / 0.12).clamp(0.0, 1.0);
                    p[0] *= 1.0 + 0.14 * t;
                }
                p
            },
        );
        // Pelvis / Hip (`y = 0.65..0.79`).
        add_ellipsoid(
            &mut verts,
            &mut tris,
            [0.0, 0.725, -0.002],
            [0.128, 0.086, 0.084],
            10,
            16,
            4,
            &|p| p,
        );
        // Arms in T-pose bind coords so the exact same LBS podium poser & UV mapping apply!
        for (side, b_up, b_lo, b_hand) in [(1.0f32, 27u8, 32u8, 33u8), (-1.0, 30, 35, 36)] {
            add_ellipsoid(
                &mut verts,
                &mut tris,
                [side * 0.235, 1.032, -0.024],
                [0.125, 0.048, 0.048],
                10,
                14,
                b_up,
                &|p| p,
            );
            add_ellipsoid(
                &mut verts,
                &mut tris,
                [side * 0.435, 1.022, -0.026],
                [0.115, 0.040, 0.040],
                10,
                14,
                b_lo,
                &|p| p,
            );
            add_ellipsoid(
                &mut verts,
                &mut tris,
                [side * 0.585, 1.006, -0.022],
                [0.068, 0.032, 0.048],
                8,
                12,
                b_hand,
                &|p| p,
            );
        }
        // Legs (`y = 0.10..0.72`) and Sneakers (`y = 0.00..0.10`, toes at `z = +0.14`).
        for (side, b_th, b_sh, b_ft) in [(1.0f32, 7u8, 13u8, 11u8), (-1.0, 9, 17, 15)] {
            add_ellipsoid(
                &mut verts,
                &mut tris,
                [side * 0.082, 0.520, -0.008],
                [0.064, 0.185, 0.066],
                12,
                16,
                b_th,
                &|p| p,
            );
            add_ellipsoid(
                &mut verts,
                &mut tris,
                [side * 0.088, 0.245, -0.020],
                [0.052, 0.165, 0.054],
                12,
                16,
                b_sh,
                &|p| p,
            );
            add_ellipsoid(
                &mut verts,
                &mut tris,
                [side * 0.092, 0.046, 0.026],
                [0.054, 0.048, 0.112],
                10,
                16,
                b_ft,
                &|mut p| {
                    if p[1] < 0.004 {
                        p[1] = 0.004;
                    }
                    p
                },
            );
        }

        Self {
            source_label: format!(
                "Xbox 360 Avatar 3D ({} verts · {} tris)",
                verts.len(),
                tris.len()
            ),
            verts,
            tris,
            from_original: false,
        }
    }
}

fn strip_npy_header(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 12 || &bytes[0..6] != b"\x93NUMPY" {
        return None;
    }
    let major = bytes[6];
    let (hdr_len, prefix) = if major == 1 {
        (u16::from_le_bytes([bytes[8], bytes[9]]) as usize, 10usize)
    } else if major >= 2 && bytes.len() >= 14 {
        (
            u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize,
            12usize,
        )
    } else {
        return None;
    };
    let start = prefix.checked_add(hdr_len)?;
    bytes.get(start..)
}

/// Key uniquely identifying a cached rendered 3D preview image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarRenderKey {
    pub yaw_tenth_deg: i32,
    pub female: bool,
    pub skin: u32,
    pub hair: u32,
    pub shirt: u32,
    pub trousers: u32,
    pub shoes: u32,
    pub name: String,
    pub from_original: bool,
}

#[inline]
fn rot_z(v: [f32; 3], a: f32) -> [f32; 3] {
    let (s, c) = a.sin_cos();
    [v[0] * c - v[1] * s, v[0] * s + v[1] * c, v[2]]
}

#[inline]
fn rot_y(v: [f32; 3], a: f32) -> [f32; 3] {
    let (s, c) = a.sin_cos();
    [v[0] * c + v[2] * s, v[1], -v[0] * s + v[2] * c]
}

#[inline]
fn rot_x(v: [f32; 3], a: f32) -> [f32; 3] {
    let (s, c) = a.sin_cos();
    [v[0], v[1] * c - v[2] * s, v[1] * s + v[2] * c]
}

/// Applies the Xbox 360 podium bone transform for bone `b` to `(pos, normal)`.
fn transform_bone(b: u8, p: [f32; 3], n: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let r_shoulder = [0.138, 1.032, -0.025];
    let l_shoulder = [-0.138, 1.032, -0.025];
    let r_elbow = [0.345, 1.028, -0.026];
    let l_elbow = [-0.345, 1.028, -0.026];

    let apply_pivot = |pt: [f32; 3], nr: [f32; 3], piv: [f32; 3], rz: f32, ry: f32, rx: f32| {
        let d = [pt[0] - piv[0], pt[1] - piv[1], pt[2] - piv[2]];
        let d = rot_x(rot_y(rot_z(d, rz), ry), rx);
        let nr = rot_x(rot_y(rot_z(nr, rz), ry), rx);
        ([d[0] + piv[0], d[1] + piv[1], d[2] + piv[2]], nr)
    };

    match b {
        // Right clavicle
        12 => apply_pivot(p, n, [0.06, 1.045, -0.025], -0.26, 0.02, 0.0),
        // Right upper arm
        26 | 27 => apply_pivot(p, n, r_shoulder, -1.26, 0.14, 0.0),
        // Right forearm + wrist + palm + fingers (gentle elbow bend + relaxed shoulder drop)
        31..=33 | 37..=40 | 43 | 51..=55 | 61..=65 => {
            let (p1, n1) = apply_pivot(p, n, r_elbow, 0.10, -0.26, 0.0);
            apply_pivot(p1, n1, r_shoulder, -1.26, 0.14, 0.0)
        }
        // Left clavicle
        16 => apply_pivot(p, n, [-0.06, 1.045, -0.025], 0.26, -0.02, 0.0),
        // Left upper arm
        29 | 30 => apply_pivot(p, n, l_shoulder, 1.26, -0.14, 0.0),
        // Left forearm + wrist + palm + fingers
        34..=36 | 44..=47 | 50 | 56..=60 | 66..=70 => {
            let (p1, n1) = apply_pivot(p, n, l_elbow, -0.10, 0.26, 0.0);
            apply_pivot(p1, n1, l_shoulder, 1.26, -0.14, 0.0)
        }
        _ => (p, n),
    }
}

/// Poses one vertex from T-pose into the Xbox 360 podium stance using its 4 LBS bone weights.
fn pose_vertex(v: &AvatarVertex, female: bool) -> ([f32; 3], [f32; 3]) {
    let mut bp = v.bind_pos;
    if female {
        // Subtle Xbox 360 Female body proportions: slightly slimmer shoulders & tapered waist.
        if bp[1] > 0.74 && bp[1] < 1.11 && bp[0].abs() < 0.22 {
            let waist = 1.0 - ((bp[1] - 0.84).abs() / 0.14).clamp(0.0, 1.0);
            bp[0] *= 0.93 - 0.10 * waist;
            bp[2] *= 0.96;
        }
    }
    let total_w: u32 = v.weights.iter().map(|&w| u32::from(w)).sum();
    if total_w == 0 {
        return (bp, v.normal);
    }
    let mut out_p = [0.0f32; 3];
    let mut out_n = [0.0f32; 3];
    let inv = 1.0 / total_w as f32;
    for i in 0..4 {
        let w = f32::from(v.weights[i]) * inv;
        if w <= 0.0 {
            continue;
        }
        let (tp, tn) = transform_bone(v.bones[i], bp, v.normal);
        for c in 0..3 {
            out_p[c] += tp[c] * w;
            out_n[c] += tn[c] * w;
        }
    }
    let nl = (out_n[0] * out_n[0] + out_n[1] * out_n[1] + out_n[2] * out_n[2]).sqrt();
    if nl > 1e-5 {
        out_n = [out_n[0] / nl, out_n[1] / nl, out_n[2] / nl];
    }
    (out_p, out_n)
}

#[inline]
fn rgb_f32(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xFF) as f32 / 255.0,
        ((hex >> 8) & 0xFF) as f32 / 255.0,
        (hex & 0xFF) as f32 / 255.0,
    ]
}

fn base_color_at(bind_pos: [f32; 3], style: &AvatarAppearance) -> [f32; 3] {
    let [x, y, _z] = bind_pos;
    if y > 1.085 || (y > 0.85 && x.abs() > 0.27) {
        rgb_f32(style.skin_color)
    } else if y > 0.76 {
        rgb_f32(style.shirt_color)
    } else if y > 0.10 {
        rgb_f32(style.trousers_color)
    } else {
        rgb_f32(style.shoes_color)
    }
}

fn sample_atlas_bilinear(atlas: &[u8], u: f32, v: f32) -> [f32; 4] {
    let s = DETAIL_TEX_SIZE as f32;
    let fx = (u.clamp(0.0, 1.0) * s - 0.5).clamp(0.0, s - 1.001);
    let fy = (v.clamp(0.0, 1.0) * s - 0.5).clamp(0.0, s - 1.001);
    let x0 = fx as usize;
    let y0 = fy as usize;
    let x1 = (x0 + 1).min(DETAIL_TEX_SIZE as usize - 1);
    let y1 = (y0 + 1).min(DETAIL_TEX_SIZE as usize - 1);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let sz = DETAIL_TEX_SIZE as usize;
    let px = |x: usize, y: usize| -> [f32; 4] {
        let o = (y * sz + x) * 4;
        [
            atlas[o] as f32 / 255.0,
            atlas[o + 1] as f32 / 255.0,
            atlas[o + 2] as f32 / 255.0,
            atlas[o + 3] as f32 / 255.0,
        ]
    };
    let c00 = px(x0, y0);
    let c10 = px(x1, y0);
    let c01 = px(x0, y1);
    let c11 = px(x1, y1);
    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = c00[c] + (c10[c] - c00[c]) * tx;
        let bot = c01[c] + (c11[c] - c01[c]) * tx;
        out[c] = top + (bot - top) * ty;
    }
    out
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn norm3(v: [f32; 3]) -> [f32; 3] {
    let l = dot3(v, v).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

/// Renders a crisp 2× supersampled 3D Xbox 360 Avatar preview onto a glowing Xbox 360 podium.
pub fn render_avatar_3d_image(
    mesh: &AvatarMesh,
    style: &AvatarAppearance,
    yaw_deg: f32,
    out_w: usize,
    out_h: usize,
) -> ColorImage {
    let ss = 2usize;
    let w = out_w * ss;
    let h = out_h * ss;
    let mut fb = vec![0u8; w * h * 4];
    let mut zbuf = vec![f32::INFINITY; w * h];

    // 1. Xbox 360 NXE Studio Background + Perspective Glowing Green Podium Disc + Foot Shadow.
    let cx = w as f32 * 0.5;
    let podium_cy = h as f32 * 0.835;
    let podium_rx = w as f32 * 0.34;
    let podium_ry = h as f32 * 0.052;
    for py in 0..h {
        let ny = py as f32 / h as f32;
        for px in 0..w {
            let nx = (px as f32 - cx) / (w as f32 * 0.5);
            // Deep charcoal-emerald vertical gradient
            let mut r = 0.045 + (1.0 - ny) * 0.030;
            let mut g = 0.075 + (1.0 - ny) * 0.055;
            let mut b = 0.062 + (1.0 - ny) * 0.040;
            // Soft Xbox green studio spotlight halo behind the avatar torso/head
            let spot_d = (nx * 1.1).hypot((ny - 0.44) * 1.25);
            let spot = (1.0 - spot_d.clamp(0.0, 1.0)).powi(2) * 0.24;
            r += spot * 0.36;
            g += spot * 0.82;
            b += spot * 0.16;

            // Perspective podium disc under the avatar
            let dx = (px as f32 - cx) / podium_rx;
            let dy = (py as f32 - podium_cy) / podium_ry;
            let pd = dx.hypot(dy);
            if pd < 1.35 {
                // Soft outer lime glow on floor
                let halo = ((1.35 - pd) / 0.45).clamp(0.0, 1.0).powi(2) * 0.22;
                r += halo * 0.35;
                g += halo * 0.90;
                b += halo * 0.15;
            }
            if pd <= 1.0 {
                // Brushed graphite metallic pedestal top
                let sheen = 0.14 + 0.10 * (1.0 - pd * pd);
                r = 0.06 + sheen * 0.60;
                g = 0.10 + sheen * 0.85;
                b = 0.08 + sheen * 0.65;
                // Concentric Xbox 360 Ring of Light accent rings
                let ring_outer = (1.0 - ((pd - 0.93).abs() / 0.055).clamp(0.0, 1.0)).powi(2);
                let ring_inner = (1.0 - ((pd - 0.72).abs() / 0.025).clamp(0.0, 1.0)).powi(2) * 0.55;
                let ring = (ring_outer + ring_inner).min(1.0);
                r = r * (1.0 - ring) + 0.58 * ring;
                g = g * (1.0 - ring) + 0.96 * ring;
                b = b * (1.0 - ring) + 0.26 * ring;
                // Soft contact shadow directly under both sneakers
                let sd = ((px as f32 - cx) / (podium_rx * 0.44))
                    .hypot((py as f32 - podium_cy) / (podium_ry * 0.55));
                let shadow = (1.0 - sd.clamp(0.0, 1.0)).powi(2) * 0.58;
                r *= 1.0 - shadow;
                g *= 1.0 - shadow;
                b *= 1.0 - shadow;
            }
            let o = (py * w + px) * 4;
            fb[o] = (r.clamp(0.0, 1.0) * 255.0) as u8;
            fb[o + 1] = (g.clamp(0.0, 1.0) * 255.0) as u8;
            fb[o + 2] = (b.clamp(0.0, 1.0) * 255.0) as u8;
            fb[o + 3] = 255;
        }
    }

    // 2. Synthesize the exact same 256×256 Xbox 360 Avatar detail atlas used in-game!
    let mut full_style = *style;
    full_style.wears_mask = HAIR | SHIRT | TROUSERS | SHOES;
    let atlas = render_detail_atlas_rgba(&full_style);

    // 3. Pose & project all vertices with a flattering 3D studio perspective camera.
    let yaw = yaw_deg.to_radians();
    let cam_pitch = -0.055f32; // slight studio tilt down toward podium
    let cam_dist = 3.22f32;
    let target_y = 0.755f32;
    let fov_scale = h as f32 * 1.66;

    #[derive(Clone, Copy)]
    struct ProjVert {
        sx: f32,
        sy: f32,
        inv_z: f32,
        world_n: [f32; 3],
        world_p: [f32; 3],
        bind_pos: [f32; 3],
    }

    let mut pverts = Vec::with_capacity(mesh.verts.len());
    for v in &mesh.verts {
        let (pp, pn) = pose_vertex(v, style.female);
        let wp = rot_y(pp, yaw);
        let wn = rot_y(pn, yaw);
        // Camera sits at (0, target_y, +cam_dist) looking toward -Z.
        let rel = [wp[0], wp[1] - target_y, wp[2]];
        let cr = rot_x(rel, cam_pitch);
        let depth = (cam_dist - cr[2]).max(0.2);
        let inv_z = 1.0 / depth;
        let sx = cx + cr[0] * inv_z * fov_scale;
        let sy = h as f32 * 0.468 - cr[1] * inv_z * fov_scale;
        pverts.push(ProjVert {
            sx,
            sy,
            inv_z,
            world_n: wn,
            world_p: wp,
            bind_pos: v.bind_pos,
        });
    }

    // 4. Studio 3-point + Xbox 360 Rim Lighting setup.
    let key_dir = norm3([0.45, 0.72, 0.65]);
    let fill_dir = norm3([-0.68, 0.30, 0.42]);
    let rim_dir = norm3([-0.25, 0.45, -0.85]);
    let cam_pos = [0.0, target_y + 0.16, cam_dist];

    // 5. Perspective-correct Z-buffered triangle rasterizer.
    let edge = |ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32| {
        (px - ax) * (by - ay) - (py - ay) * (bx - ax)
    };
    for &[ia, ib, ic] in &mesh.tris {
        let (a, b, c) = (
            pverts[ia as usize],
            pverts[ib as usize],
            pverts[ic as usize],
        );
        let area = edge(a.sx, a.sy, b.sx, b.sy, c.sx, c.sy);
        if area.abs() < 1e-4 {
            continue;
        }
        // Keep front-facing & double-sided (original Xbox 360 mesh winding varies slightly on ears/sleeves).
        let sign = if area > 0.0 { 1.0 } else { -1.0 };
        let inv_area = 1.0 / area.abs();

        let min_x = a.sx.min(b.sx).min(c.sx).floor().max(0.0) as usize;
        let max_x = a.sx.max(b.sx).max(c.sx).ceil().min((w - 1) as f32) as usize;
        let min_y = a.sy.min(b.sy).min(c.sy).floor().max(0.0) as usize;
        let max_y = a.sy.max(b.sy).max(c.sy).ceil().min((h - 1) as f32) as usize;
        if min_x > max_x || min_y > max_y {
            continue;
        }

        for py in min_y..=max_y {
            let fy = py as f32 + 0.5;
            for px in min_x..=max_x {
                let fx = px as f32 + 0.5;
                let w0 = edge(b.sx, b.sy, c.sx, c.sy, fx, fy) * sign;
                let w1 = edge(c.sx, c.sy, a.sx, a.sy, fx, fy) * sign;
                let w2 = edge(a.sx, a.sy, b.sx, b.sy, fx, fy) * sign;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let l0 = w0 * inv_area;
                let l1 = w1 * inv_area;
                let l2 = w2 * inv_area;
                let inv_z = l0 * a.inv_z + l1 * b.inv_z + l2 * c.inv_z;
                let z = 1.0 / inv_z;
                let idx = py * w + px;
                if z >= zbuf[idx] {
                    continue;
                }
                zbuf[idx] = z;

                let p0 = l0 * a.inv_z * z;
                let p1 = l1 * b.inv_z * z;
                let p2 = l2 * c.inv_z * z;
                let interp3 = |va: [f32; 3], vb: [f32; 3], vc: [f32; 3]| {
                    [
                        va[0] * p0 + vb[0] * p1 + vc[0] * p2,
                        va[1] * p0 + vb[1] * p1 + vc[1] * p2,
                        va[2] * p0 + vb[2] * p1 + vc[2] * p2,
                    ]
                };
                let bpos = interp3(a.bind_pos, b.bind_pos, c.bind_pos);
                let wpos = interp3(a.world_p, b.world_p, c.world_p);
                let mut n = norm3(interp3(a.world_n, b.world_n, c.world_n));
                let vdir = norm3([
                    cam_pos[0] - wpos[0],
                    cam_pos[1] - wpos[1],
                    cam_pos[2] - wpos[2],
                ]);
                if dot3(n, vdir) < 0.0 {
                    n = [-n[0], -n[1], -n[2]];
                }

                // Exact same albedo + 256×256 detail overlay blend as in-game `ps 112e10dd39810607`!
                let base = base_color_at(bpos, &full_style);
                let [u, v_uv] = detail_uv_for_pos(bpos);
                let ov = sample_atlas_bilinear(&atlas, u, v_uv);
                let oa = ov[3];
                let albedo = [
                    base[0] * (1.0 - oa) + ov[0] * oa,
                    base[1] * (1.0 - oa) + ov[1] * oa,
                    base[2] * (1.0 - oa) + ov[2] * oa,
                ];

                // Warm half-Lambert Xbox 360 Avatar shading + cool fill + rim + green floor bounce!
                let ndl = dot3(n, key_dir);
                let half_lambert = (ndl * 0.5 + 0.5).clamp(0.0, 1.0).powf(1.35);
                let fill = dot3(n, fill_dir).max(0.0);
                let ndv = dot3(n, vdir).clamp(0.0, 1.0);
                let fresnel = (1.0 - ndv).powf(2.4);
                let rim = fresnel * (0.45 + 0.55 * dot3(n, rim_dir).max(0.0));
                let floor_bounce =
                    (-n[1]).max(0.0) * (1.0 - (wpos[1] / 1.5).clamp(0.0, 1.0)) * 0.24;
                let hvec = norm3([
                    key_dir[0] + vdir[0],
                    key_dir[1] + vdir[1],
                    key_dir[2] + vdir[2],
                ]);
                let spec_power = if bpos[1] > 1.12 { 28.0 } else { 18.0 };
                let spec = dot3(n, hvec).max(0.0).powf(spec_power)
                    * if bpos[1] < 0.12 { 0.22 } else { 0.14 };

                let lit_r = albedo[0] * (0.28 + 0.78 * half_lambert + 0.16 * fill)
                    + rim * 0.22
                    + floor_bounce * 0.14
                    + spec;
                let lit_g = albedo[1] * (0.29 + 0.78 * half_lambert + 0.20 * fill)
                    + rim * 0.28
                    + floor_bounce * 0.42
                    + spec;
                let lit_b = albedo[2] * (0.30 + 0.74 * half_lambert + 0.24 * fill)
                    + rim * 0.22
                    + floor_bounce * 0.10
                    + spec;

                let o = idx * 4;
                fb[o] = (lit_r.clamp(0.0, 1.0) * 255.0) as u8;
                fb[o + 1] = (lit_g.clamp(0.0, 1.0) * 255.0) as u8;
                fb[o + 2] = (lit_b.clamp(0.0, 1.0) * 255.0) as u8;
                fb[o + 3] = 255;
            }
        }
    }

    // 6. 2×2 box-downsample supersampled framebuffer to crisp anti-aliased `out_w × out_h` ColorImage.
    let mut out = vec![0u8; out_w * out_h * 4];
    for y in 0..out_h {
        for x in 0..out_w {
            let mut sum = [0u32; 4];
            for dy in 0..ss {
                for dx in 0..ss {
                    let o = ((y * ss + dy) * w + (x * ss + dx)) * 4;
                    for c in 0..4 {
                        sum[c] += u32::from(fb[o + c]);
                    }
                }
            }
            let dst = (y * out_w + x) * 4;
            for c in 0..4 {
                out[dst + c] = ((sum[c] + 2) / 4) as u8;
            }
        }
    }
    ColorImage::from_rgba_unmultiplied([out_w, out_h], &out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parametric_and_original_avatar_render_nonempty_podium_images() {
        let fallback = AvatarMesh::build_parametric_xbox360();
        assert!(!fallback.from_original);
        assert!(fallback.verts.len() > 500 && fallback.tris.len() > 500);

        let style = AvatarAppearance {
            female: false,
            skin_color: 0xC98F6B,
            hair_color: 0x3B2A1E,
            eye_color: 0x3B6EA5,
            shirt_color: 0x5DC21E,
            trousers_color: 0x3A3D48,
            shoes_color: 0xD8D8D8,
            wears_mask: HAIR | SHIRT | TROUSERS | SHOES,
            style_variant: 0,
        };
        let img = render_avatar_3d_image(&fallback, &style, 18.0, 120, 150);
        assert_eq!(img.resolution(), [120, 150]);

        // Also test real Kinect Sports XAVATAR_MODEL when present locally.
        let ks_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../generated/ks");
        if ks_dir.join("mesh_vb.npy").exists() {
            let real = AvatarMesh::load_from_dirs(&[ks_dir]);
            assert!(
                real.from_original,
                "should load real Kinect Sports XAVATAR_MODEL"
            );
            assert_eq!(real.verts.len(), 2252);
            assert_eq!(real.tris.len(), 3258);
            let real_img = render_avatar_3d_image(&real, &style, 22.0, 140, 175);
            assert_eq!(real_img.resolution(), [140, 175]);
        }
    }
}
