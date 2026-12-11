//! Xenos draws on `wgpu` (ADR-014): the command processor calls [`XenosRenderer::draw`] at every
//! `DRAW_INDX`. Render targets are host textures keyed by EDRAM base; resolves copy them back to
//! guest memory in the destination texture layout, so textures and the frontbuffer read them.

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use xenrust_cpu::GuestMemory;

use crate::pm4::ShaderStage;
use crate::texture::{self, TextureFetch};
use crate::translate::{self, Translated, VertexFetchSlice};

const RB_SURFACE_INFO: usize = 0x2000;
const RB_COLOR_INFO: [usize; 4] = [0x2001, 0x2003, 0x2004, 0x2005];
const RB_DEPTH_INFO: usize = 0x2002;
const PA_SC_SCREEN_SCISSOR_TL: usize = 0x200E;
const PA_SC_SCREEN_SCISSOR_BR: usize = 0x200F;
const PA_SC_WINDOW_OFFSET: usize = 0x2080;
const PA_SC_WINDOW_SCISSOR_TL: usize = 0x2081;
const PA_SC_WINDOW_SCISSOR_BR: usize = 0x2082;
const VGT_INDX_OFFSET: usize = 0x2102;
const VGT_MULTI_PRIM_IB_RESET_INDX: usize = 0x2103;
const RB_COLOR_MASK: usize = 0x2104;
const RB_BLEND_RED: usize = 0x2105;
const RB_STENCILREFMASK: usize = 0x210D;
const RB_ALPHA_REF: usize = 0x210E;
const PA_CL_VPORT_XSCALE: usize = 0x210F;
const RB_DEPTHCONTROL: usize = 0x2200;
const RB_BLENDCONTROL0: usize = 0x2201;
const RB_COLORCONTROL: usize = 0x2202;
const PA_SU_SC_MODE_CNTL: usize = 0x2205;
const PA_CL_VTE_CNTL: usize = 0x2206;
const RB_MODECONTROL: usize = 0x2208;
const PA_SU_VTX_CNTL: usize = 0x2302;
const RB_COPY_CONTROL: usize = 0x2318;
const RB_COPY_DEST_BASE: usize = 0x2319;
const RB_COPY_DEST_PITCH: usize = 0x231A;
const RB_COPY_DEST_INFO: usize = 0x231B;
const RB_DEPTH_CLEAR: usize = 0x231D;
const RB_COLOR_CLEAR: usize = 0x231E;
const ALU_CONSTS: usize = 0x4000;
const FETCH_CONSTS: usize = 0x4800;
const BOOL_CONSTS: usize = 0x4900;
const LOOP_CONSTS: usize = 0x4908;

/// Host render target height: EDRAM rows are in no register; 2048 covers 720p and tiles.
const RT_HEIGHT: u32 = 2048;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth24PlusStencil8;
/// Byte size of one draw's ALU constant uniform block (512 vec4s, 256-byte aligned).
const CONSTS_STRIDE: usize = 2048 * 4;
/// Byte size of one draw's `Draw` uniform struct (148 u32s = 592 B) and its 256-byte aligned stride.
const DRAW_SIZE: usize = 148 * 4;
const DRAW_STRIDE: usize = 768;
/// Maximum draws buffered in the uniform arenas before an automatic flush.
const MAX_BATCH_DRAWS: usize = 512;
const INITIAL_VDATA_BYTES: usize = 4 * 1024 * 1024;
const INITIAL_VLIST_WORDS: usize = 131_072;
/// Soft VRAM budget for cached decoded guest textures; stale entries (>3 s unused) are evicted
/// once cached textures exceed this cap so song/scene transitions never exhaust 4 GiB GPUs.
const MAX_CACHED_TEX_BYTES: usize = 256 * 1024 * 1024;
const TEX_EVICT_AGE_SWAPS: u64 = 180;

static NEXT_TEX_ID: AtomicU64 = AtomicU64::new(10);
fn alloc_tex_id() -> u64 {
    NEXT_TEX_ID.fetch_add(1, Ordering::Relaxed)
}

/// Where a draw's indices come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexSource {
    /// 0, 1, 2, ...
    Auto,
    /// `count` 16- or 32-bit indices at physical `phys`, byte order `endian` (Xenos `Endian`).
    Dma { phys: u32, wide: bool, endian: u32 },
}

/// One `DRAW_INDX` as the command processor decoded it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawCall {
    pub prim: u32,
    pub count: u32,
    pub index: IndexSource,
}

/// Turns guest primitives into the vertex list the translated vertex shader walks: a triangle
/// list of guest indices, where an entry with bit 31 set is corner `(e >> 28) & 3` of the second
/// triangle of the rectangle whose three indices start at entry `e & 0x0FFFFFFF`.
/// `None` for primitive types that are not drawn yet.
pub fn assemble(prim: u32, indices: &[u32], reset: Option<u32>) -> Option<Vec<u32>> {
    let segments: Vec<&[u32]> = match reset {
        Some(r) if matches!(prim, 5 | 6) => indices.split(|&i| i == r).collect(),
        _ => vec![indices],
    };
    let mut out = Vec::with_capacity(indices.len() * 2);
    for s in segments {
        match prim {
            4 => out.extend_from_slice(&s[..s.len() / 3 * 3]),
            5 => (1..s.len().saturating_sub(1)).for_each(|k| out.extend([s[0], s[k], s[k + 1]])),
            6 => (0..s.len().saturating_sub(2)).for_each(|k| {
                if k % 2 == 0 {
                    out.extend([s[k], s[k + 1], s[k + 2]]);
                } else {
                    out.extend([s[k + 1], s[k], s[k + 2]]);
                }
            }),
            8 => s.as_chunks::<3>().0.iter().for_each(|t| {
                let k = out.len() as u32;
                out.extend_from_slice(t);
                out.extend((0..3).map(|sel| 0x8000_0000 | sel << 28 | k));
            }),
            13 => s
                .as_chunks::<4>()
                .0
                .iter()
                .for_each(|q| out.extend([q[0], q[1], q[2], q[0], q[2], q[3]])),
            _ => return None,
        }
    }
    Some(out)
}

fn s15(v: u32) -> i32 {
    ((v << 17) as i32) >> 17
}

fn window_offset(regs: &[u32]) -> (i32, i32) {
    let v = regs[PA_SC_WINDOW_OFFSET];
    (s15(v & 0x7FFF), s15((v >> 16) & 0x7FFF))
}

/// Xenia's `GetScissor` without the surface pitch clamp: the screen scissor intersected with the
/// window scissor (moved by the window offset unless disabled), as `[x0, y0, x1, y1)`.
fn scissor(regs: &[u32]) -> [i32; 4] {
    let (stl, sbr) = (regs[PA_SC_SCREEN_SCISSOR_TL], regs[PA_SC_SCREEN_SCISSOR_BR]);
    let (tl, br) = (regs[PA_SC_WINDOW_SCISSOR_TL], regs[PA_SC_WINDOW_SCISSOR_BR]);
    let mut w = [
        tl & 0x3FFF,
        (tl >> 16) & 0x3FFF,
        br & 0x3FFF,
        (br >> 16) & 0x3FFF,
    ]
    .map(|v| v as i32);
    if tl >> 31 == 0 {
        let (ox, oy) = window_offset(regs);
        w = [w[0] + ox, w[1] + oy, w[2] + ox, w[3] + oy];
    }
    let x0 = s15(stl & 0x7FFF).max(w[0]).max(0);
    let y0 = s15((stl >> 16) & 0x7FFF).max(w[1]).max(0);
    let x1 = s15(sbr & 0x7FFF).min(w[2]).max(x0);
    let y1 = s15((sbr >> 16) & 0x7FFF).min(w[3]).max(y0);
    [x0, y0, x1, y1]
}

/// Xenia's `GetResolveInfo` rectangle `[x0, y0, x1, y1)` in EDRAM pixels: from the three
/// Direct3D 9 vertices in `verts` (or the destination size), window offset, scissor, aligned to 8.
pub fn resolve_rect(regs: &[u32], verts: Option<[f32; 6]>) -> [u32; 4] {
    let [mut x0, mut y0, mut x1, mut y1] = match verts {
        Some(v) => {
            let half = if regs[PA_SU_VTX_CNTL] & 1 == 0 {
                0.5
            } else {
                0.0
            };
            let fixed = |f: f32| ((f + half) * 256.0).round() as i32;
            let (xs, ys) = ([v[0], v[2], v[4]].map(fixed), [v[1], v[3], v[5]].map(fixed));
            let lo = |a: [i32; 3]| (a.into_iter().min().unwrap_or(0) + 127) >> 8;
            let hi = |a: [i32; 3]| (a.into_iter().max().unwrap_or(0) + 127) >> 8;
            [lo(xs), lo(ys), hi(xs), hi(ys)]
        }
        None => {
            let p = regs[RB_COPY_DEST_PITCH];
            let w = (p & 0x3FFF).min(regs[RB_SURFACE_INFO] & 0x3FFF);
            [0, 0, w as i32, ((p >> 16) & 0x3FFF) as i32]
        }
    };
    if (regs[PA_SU_SC_MODE_CNTL] >> 16) & 1 != 0 {
        let (ox, oy) = window_offset(regs);
        [x0, y0, x1, y1] = [x0 + ox, y0 + oy, x1 + ox, y1 + oy];
    }
    let s = scissor(regs);
    [x0, y0, x1, y1] = [
        x0.clamp(s[0], s[2]),
        y0.clamp(s[1], s[3]),
        x1.clamp(s[0], s[2]),
        y1.clamp(s[1], s[3]),
    ];
    [x0, y0, x1, y1] = [x0 & !7, y0 & !7, (x1 + 7) & !7, (y1 + 7) & !7];
    let pitch = (regs[RB_SURFACE_INFO] & 0x3FFF & !7) as i32;
    [x0, x1] = [x0.min(pitch), x1.min(pitch)];
    if x0 >= x1 || y0 >= y1 {
        return [x0 as u32, y0 as u32, x0 as u32, y0 as u32];
    }
    [x0 as u32, y0 as u32, x1 as u32, y1 as u32]
}

/// Guest-to-host clip space for a `width` x `height` host viewport: `(ndc_scale, ndc_offset)`.
/// The guest viewport (`PA_CL_VPORT_*` where enabled), window offset and Direct3D 9 half-pixel
/// offset fold into one scale and offset; the host viewport covers the whole target.
pub fn ndc_transform(regs: &[u32], width: u32, height: u32) -> ([f32; 4], [f32; 4]) {
    let vte = regs[PA_CL_VTE_CNTL];
    let reg = |i: usize, off: f32| {
        if (vte >> i) & 1 != 0 {
            f32::from_bits(regs[PA_CL_VPORT_XSCALE + i])
        } else {
            off
        }
    };
    let (sx, ox, sy, oy, sz, oz) = (
        reg(0, 1.0),
        reg(1, 0.0),
        reg(2, 1.0),
        reg(3, 0.0),
        reg(4, 1.0),
        reg(5, 0.0),
    );
    let mut add = [0.0f32; 2];
    if (regs[PA_SU_SC_MODE_CNTL] >> 16) & 1 != 0 {
        let (wx, wy) = window_offset(regs);
        add = [wx as f32, wy as f32];
    }
    if regs[PA_SU_VTX_CNTL] & 1 == 0 {
        add = [add[0] + 0.5, add[1] + 0.5];
    }
    let (w, h) = (width as f32, height as f32);
    (
        [2.0 * sx / w, -2.0 * sy / h, sz, 0.0],
        [
            2.0 * (ox + add[0]) / w - 1.0,
            1.0 - 2.0 * (oy + add[1]) / h,
            oz,
            0.0,
        ],
    )
}

/// How many draws and resolves ran, and why the others did not.
#[derive(Debug, Default)]
pub struct RenderStats {
    pub draws: u64,
    pub resolves: u64,
    pub skipped: BTreeMap<&'static str, u64>,
    /// Texture fetches that sampled the white placeholder, per `(format, dimension)`.
    pub fallback_textures: BTreeMap<(u32, u32), u64>,
    /// Texture uploads per format.
    pub uploads: BTreeMap<u32, u64>,
    pub vertex_bytes: u64,
    pub time: BTreeMap<&'static str, Duration>,
    /// Draws of primitive types not drawn yet: `(prim, vs hash, ps hash, RB_SURFACE_INFO,
    /// RB_COLOR_MASK)` to `(draws, most indices)`.
    pub unsupported: BTreeMap<UnsupportedKey, (u64, u32)>,
    /// Render targets kept for `XENOS_DUMP_DRAWS`: name, width, height, RGBA8.
    pub snapshots: Vec<(String, u32, u32, Vec<u8>)>,
    /// Frontbuffer swaps seen.
    pub swaps: u64,
}

/// Debugging aid: `XENOS_TRACE_VS=hash` limits the per-frame trace to one vertex shader.
fn trace_vs() -> Option<u64> {
    static VS: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *VS.get_or_init(|| u64::from_str_radix(&std::env::var("XENOS_TRACE_VS").ok()?, 16).ok())
}

/// Debugging aid: `XENOS_TRACE_EVERY=n` prints every draw of every n-th frame.
fn trace_every() -> Option<u64> {
    static EVERY: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| {
        std::env::var("XENOS_TRACE_EVERY")
            .ok()?
            .parse()
            .ok()
            .filter(|&n| n > 0)
    })
}

fn parse_env_range(var: &str) -> Option<(u64, u64)> {
    let v = std::env::var(var).ok()?;
    let (a, b) = v.split_once('-')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn trace_draws_range() -> Option<(u64, u64)> {
    static RANGE: std::sync::OnceLock<Option<(u64, u64)>> = std::sync::OnceLock::new();
    *RANGE.get_or_init(|| parse_env_range("XENOS_TRACE_DRAWS"))
}

fn dump_draws_range() -> Option<(u64, u64)> {
    static RANGE: std::sync::OnceLock<Option<(u64, u64)>> = std::sync::OnceLock::new();
    *RANGE.get_or_init(|| parse_env_range("XENOS_DUMP_DRAWS"))
}

/// Samples per pixel across and down for the `RB_SURFACE_INFO` MSAA mode. EDRAM stores a
/// multisampled surface like a single-sampled one of 2x height (and 2x width at 4x), so host
/// targets are kept in samples and aliased surfaces share them.
// shortcut: MSAA is supersampling here; sample order within a pixel is not Xenos's.
fn msaa_scale(regs: &[u32]) -> (u32, u32) {
    match (regs[RB_SURFACE_INFO] >> 16) & 3 {
        0 => (1, 1),
        1 => (1, 2),
        _ => (2, 2),
    }
}

/// The bind group layout of one vertex/pixel shader pair.
#[derive(Clone)]
struct Program {
    layout: wgpu::PipelineLayout,
    bgl: wgpu::BindGroupLayout,
    /// `(fetch constant, dimension)` of each texture, bound at `16 + 2k` and its sampler at `17 + 2k`.
    textures: Vec<(u32, u32)>,
    vfetch: Vec<u32>,
    vfetch_slices: HashMap<u32, VertexFetchSlice>,
}

#[derive(Clone)]
struct Target {
    id: u64,
    tex: wgpu::Texture,
    view: wgpu::TextureView,
}

/// Sentinel pixel-shader hash for the built-in EDRAM `mode 5` D24S8-to-RGBA8 clear alias pass.
const D24S8_CLEAR_PS_HASH: u64 = 0xD245_8000_0000_0001;

const D24S8_CLEAR_PS_WGSL: &str = "
struct Draw {
  bools: array<vec4<u32>, 2>,
  loops: array<vec4<u32>, 8>,
  vbase: array<vec4<u32>, 24>,
  ndc_scale: vec4<f32>,
  ndc_offset: vec4<f32>,
  alpha: vec4<u32>,
}
@group(0) @binding(1) var<uniform> draw: Draw;
@fragment
fn main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
  let d24 = u32(round(clamp(pos.z, 0.0, 1.0) * 16777215.0));
  let r = f32(draw.alpha.w & 255u) / 255.0;
  let g = f32(d24 & 255u) / 255.0;
  let b = f32((d24 >> 8u) & 255u) / 255.0;
  let a = f32((d24 >> 16u) & 255u) / 255.0;
  return vec4<f32>(r, g, b, a);
}
";

#[derive(Clone)]
struct PassTargets {
    color_key: (u32, u32, wgpu::TextureFormat),
    depth_key: (u32, u32),
    color: Target,
    depth: Target,
    width: u32,
}

struct PendingDraw {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    consts_off: u32,
    draw_off: u32,
    scissor: [u32; 4],
    blend_const: [f64; 4],
    vlist_first: u32,
    vlist_len: u32,
}

struct SwapSlot {
    buf: wgpu::Buffer,
    w: u32,
    h: u32,
    row: u32,
    rx: Option<std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
}

type BindGroupKey = (u64, u64, Vec<(u32, u64, u32)>);

struct CachedTexture {
    hash: u64,
    epoch: u64,
    last_used: u64,
    bytes: usize,
    target: Target,
    /// The [`Resolved::generation`] it was copied from; 0 when decoded from guest memory.
    source: u64,
}

/// A resolve kept on the GPU (ADR-018): the render target rectangle, not yet in guest memory
/// while `pending`.
struct Resolved {
    target: Target,
    w: u32,
    h: u32,
    /// Destination row pitch in texels, a multiple of 32.
    pitch: u32,
    /// `RB_COPY_DEST_BASE`, `RB_COPY_DEST_PITCH`, `RB_COPY_DEST_INFO`.
    dest: [u32; 3],
    generation: u64,
    pending: bool,
}

impl Resolved {
    /// The guest bytes the tiled destination spans.
    fn range(&self) -> (u32, u32) {
        let base = self.dest[0];
        (base, base + self.pitch * self.h.next_multiple_of(32) * 4)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PipelineKey {
    vs: u64,
    ps: u64,
    color: wgpu::TextureFormat,
    depth_control: u32,
    blend: u32,
    mask: u32,
    /// `PA_SU_SC_MODE_CNTL` bits 0-2: cull front, cull back, clockwise front face.
    faces: u32,
}

type CompiledShader = (wgpu::ShaderModule, Translated);

/// Draws and resolves Xenos command streams on a `wgpu` device.
pub struct XenosRenderer {
    pub adapter_name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    encoder: Option<wgpu::CommandEncoder>,
    passes: u32,
    consts_buf: wgpu::Buffer,
    draw_buf: wgpu::Buffer,
    vdata_buf: wgpu::Buffer,
    vlist_buf: wgpu::Buffer,
    vdata_cap: usize,
    vlist_cap_words: usize,
    consts_stage: Vec<u8>,
    draw_stage: Vec<u8>,
    vdata_stage: Vec<u8>,
    vlist_stage: Vec<u32>,
    tex_scratch: Vec<u8>,
    pending_target: Option<PassTargets>,
    pending_draws: Vec<PendingDraw>,
    bind_groups: HashMap<BindGroupKey, wgpu::BindGroup>,
    shaders: HashMap<(u64, bool), Option<CompiledShader>>,
    d24s8_clear_ps: wgpu::ShaderModule,
    programs: HashMap<(u64, u64), Option<Program>>,
    pipelines: HashMap<PipelineKey, Option<wgpu::RenderPipeline>>,
    targets: HashMap<(u32, u32, wgpu::TextureFormat), Target>,
    depths: HashMap<(u32, u32), Target>,
    textures: HashMap<[u32; 6], CachedTexture>,
    cached_tex_bytes: usize,
    /// `(alu_consts_gen, consts_off)` of the last ALU block staged in `consts_stage`.
    last_consts_gen: Option<(u64, u32)>,
    samplers: HashMap<u32, wgpu::Sampler>,
    /// White 2D, 3D and cube textures for fetches not decoded yet.
    placeholders: [(wgpu::TextureView, u64); 3],
    /// Bumped once per swap and whenever a resolve writes back to guest memory.
    cpu_epoch: u64,
    /// The last whole-surface 1x resolve as opaque RGBA8: `(RB_COPY_DEST_BASE, width, height, rgba)`.
    last_frame: Option<(u32, u32, u32, Vec<u8>)>,
    /// Resolves kept on the GPU, by physical destination (ADR-018).
    resolved: HashMap<u32, Resolved>,
    resolve_gen: u64,
    /// Double-buffered staging slots for non-stalling swap readback.
    swap_slots: [Option<SwapSlot>; 2],
    swap_hits: u64,
    sync_swap: bool,
    /// Channel blits from a resolve to a fetch, by [`resolve_swizzle`].
    blits: HashMap<[u8; 4], wgpu::RenderPipeline>,
    /// Extracts `(depth_f32_bits, stencil_u8)` from `Depth24PlusStencil8` into `Rg32Uint`.
    depth_extract_pipeline: Option<wgpu::RenderPipeline>,
    /// `XENRUST_READBACK_RESOLVE=1`: every resolve goes to guest memory at once.
    readback_resolves: bool,
    /// Shaders whose WGSL a trace printed already.
    traced_shaders: std::collections::HashSet<u64>,
    pub stats: RenderStats,
}

impl XenosRenderer {
    pub fn new() -> Result<Self, crate::GpuError> {
        let crate::WgpuBackend {
            adapter_name,
            device,
            queue,
            ..
        } = crate::WgpuBackend::new_headless()?;
        static ERRORS: AtomicU32 = AtomicU32::new(0);
        device.on_uncaptured_error(Arc::new(|e: wgpu::Error| {
            if ERRORS.fetch_add(1, Ordering::Relaxed) < 20 {
                eprintln!("[xenos] wgpu error: {e}");
            }
        }));
        let placeholders = [
            (wgpu::TextureViewDimension::D2, 1u64),
            (wgpu::TextureViewDimension::D3, 2u64),
            (wgpu::TextureViewDimension::Cube, 3u64),
        ]
        .map(|(d, id)| (placeholder(&device, &queue, d), id));
        let make_buf = |label, size: usize, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage,
                mapped_at_creation: false,
            })
        };
        let consts_buf = make_buf(
            "xenos consts arena",
            MAX_BATCH_DRAWS * CONSTS_STRIDE,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let draw_buf = make_buf(
            "xenos draw arena",
            MAX_BATCH_DRAWS * DRAW_STRIDE,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let vdata_buf = make_buf(
            "xenos vdata arena",
            INITIAL_VDATA_BYTES,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let vlist_buf = make_buf(
            "xenos vlist arena",
            INITIAL_VLIST_WORDS * 4,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let d24s8_clear_ps = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("xenos d24s8 clear alias"),
            source: wgpu::ShaderSource::Wgsl(D24S8_CLEAR_PS_WGSL.into()),
        });
        Ok(Self {
            adapter_name,
            device,
            queue,
            encoder: None,
            passes: 0,
            consts_buf,
            draw_buf,
            vdata_buf,
            vlist_buf,
            vdata_cap: INITIAL_VDATA_BYTES,
            vlist_cap_words: INITIAL_VLIST_WORDS,
            consts_stage: Vec::with_capacity(64 * CONSTS_STRIDE),
            draw_stage: Vec::with_capacity(64 * DRAW_STRIDE),
            vdata_stage: Vec::with_capacity(256 * 1024),
            vlist_stage: Vec::with_capacity(16_384),
            tex_scratch: Vec::new(),
            pending_target: None,
            pending_draws: Vec::with_capacity(256),
            bind_groups: HashMap::new(),
            shaders: HashMap::new(),
            d24s8_clear_ps,
            programs: HashMap::new(),
            pipelines: HashMap::new(),
            targets: HashMap::new(),
            depths: HashMap::new(),
            textures: HashMap::new(),
            cached_tex_bytes: 0,
            last_consts_gen: None,
            samplers: HashMap::new(),
            placeholders,
            cpu_epoch: 1,
            last_frame: None,
            resolved: HashMap::new(),
            resolve_gen: 0,
            swap_slots: [None, None],
            swap_hits: 0,
            sync_swap: std::env::var_os("XENRUST_SYNC_SWAP").is_some(),
            blits: HashMap::new(),
            depth_extract_pipeline: None,
            readback_resolves: std::env::var_os("XENRUST_READBACK_RESOLVE").is_some(),
            traced_shaders: Default::default(),
            stats: RenderStats::default(),
        })
    }

    /// One `DRAW_INDX`: a draw into the bound render targets, or in copy mode a resolve.
    pub fn draw(
        &mut self,
        regs: &[u32],
        mem: &GuestMemory,
        call: &DrawCall,
        vs: &[u32],
        ps: &[u32],
    ) {
        let vh = if vs.is_empty() { 0 } else { hash_words(vs) };
        let ph = if ps.is_empty() { 0 } else { hash_words(ps) };
        self.draw_with_hints(regs, mem, call, vs, ps, vh, ph, 0);
    }

    /// One `DRAW_INDX` with precomputed shader hashes and an ALU-constants generation tag from
    /// `CommandProcessor`, avoiding redundant hashing and duplicate 8 KiB constant uploads.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_with_hints(
        &mut self,
        regs: &[u32],
        mem: &GuestMemory,
        call: &DrawCall,
        vs: &[u32],
        ps: &[u32],
        vs_hash: u64,
        ps_hash: u64,
        alu_consts_gen: u64,
    ) {
        if self.tracing() {
            eprintln!(
                "[trace f{}] mode {} surf {:08X} color {:08X} dinfo {:08X} stn {:08X} prim {} n {} mask {:X} blend {:08X} depth {:08X} copy {:08X} dest {:08X} dinfo2 {:08X}",
                self.stats.swaps,
                regs[RB_MODECONTROL] & 7,
                regs[RB_SURFACE_INFO],
                regs[RB_COLOR_INFO[0]],
                regs[RB_DEPTH_INFO],
                regs[RB_STENCILREFMASK],
                call.prim,
                call.count,
                regs[RB_COLOR_MASK],
                regs[RB_BLENDCONTROL0],
                regs[RB_DEPTHCONTROL],
                regs[RB_COPY_CONTROL],
                regs[RB_COPY_DEST_BASE],
                regs[RB_COPY_DEST_INFO]
            );
        }
        match regs[RB_MODECONTROL] & 7 {
            4 | 5 => {
                self.draw_primitives(regs, mem, call, vs, ps, vs_hash, ps_hash, alu_consts_gen)
            }
            6 => self.resolve(regs, mem),
            _ => self.skip("edram mode"),
        }
    }

    /// Evicts stale textures when total cached GPU texture bytes exceed [`MAX_CACHED_TEX_BYTES`].
    fn maybe_evict_textures(&mut self) {
        if self.cached_tex_bytes <= MAX_CACHED_TEX_BYTES {
            return;
        }
        let now = self.stats.swaps;
        let before = self.textures.len();
        self.textures.retain(|_, c| {
            if c.source == 0 && now.saturating_sub(c.last_used) > TEX_EVICT_AGE_SWAPS {
                self.cached_tex_bytes = self.cached_tex_bytes.saturating_sub(c.bytes);
                false
            } else {
                true
            }
        });
        if self.textures.len() != before {
            self.bind_groups.clear();
        }
    }

    /// The last resolved frame when it went to `phys`, the frontbuffer a swap shows: what the guest
    /// texture holds, without untiling it again.
    pub fn take_frame(&mut self, phys: u32) -> Option<(u32, u32, Vec<u8>)> {
        self.stats.swaps += 1;
        self.cpu_epoch += 1;
        self.maybe_evict_textures();
        if let Some(r) = self.resolved.get(&phys) {
            self.swap_hits += 1;
            let (target, w, h) = (r.target.clone(), r.w, r.h);
            if self.swap_hits == 1 || self.sync_swap {
                let (mut rgba, _) = self.read_back_raw(&target, [0, 0, w, h]);
                rgba.as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .for_each(|p| p[3] = 255);
                return Some((w, h, rgba));
            }
            let cur = (self.swap_hits as usize) & 1;
            let prev = cur ^ 1;
            // Collect any leftover mapping on `cur` (defensive) before reusing it.
            if self.swap_slots[cur]
                .as_ref()
                .is_some_and(|s| s.rx.is_some())
            {
                let _ = self.finish_swap_slot(cur);
            }
            self.kick_swap_slot(cur, &target, w, h);
            return self.finish_swap_slot(prev);
        }
        match self.last_frame.take() {
            Some((base, w, h, rgba)) if base == phys => Some((w, h, rgba)),
            other => {
                self.last_frame = other;
                None
            }
        }
    }

    fn kick_swap_slot(&mut self, idx: usize, target: &Target, w: u32, h: u32) {
        let row = (w * 4).next_multiple_of(256);
        let reuse = self.swap_slots[idx]
            .as_ref()
            .is_some_and(|s| s.w == w && s.h == h && s.row == row);
        if !reuse {
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("xenos swap staging"),
                size: u64::from(row * h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            self.swap_slots[idx] = Some(SwapSlot {
                buf,
                w,
                h,
                row,
                rx: None,
            });
        }
        self.encode_pending_draws();
        let buf = &self.swap_slots[idx].as_ref().unwrap().buf;
        let device = &self.device;
        let encoder = self
            .encoder
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.submit_encoder();
        let slot = self.swap_slots[idx].as_mut().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        slot.buf
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
        slot.rx = Some(rx);
    }

    fn finish_swap_slot(&mut self, idx: usize) -> Option<(u32, u32, Vec<u8>)> {
        let slot = self.swap_slots[idx].as_mut()?;
        let rx = slot.rx.take()?;
        let _ = self.device.poll(wgpu::PollType::Poll);
        let ready = match rx.try_recv() {
            Ok(res) => res,
            Err(_) => {
                let wait = Instant::now();
                let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
                *self.stats.time.entry("gpu wait").or_default() += wait.elapsed();
                rx.recv().unwrap_or(Ok(()))
            }
        };
        let (w, h, row) = (slot.w, slot.h, slot.row);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        if ready.is_ok()
            && let Ok(mapped) = slot.buf.slice(..).get_mapped_range()
        {
            for y in 0..h {
                rgba.extend_from_slice(&mapped[(y * row) as usize..][..(w * 4) as usize]);
            }
        }
        slot.buf.unmap();
        rgba.resize((w * h * 4) as usize, 0);
        rgba.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p[3] = 255);
        Some((w, h, rgba))
    }

    /// Encodes queued draws targeting the current render targets into a single render pass.
    fn encode_pending_draws(&mut self) {
        let Some(targets) = self.pending_target.take() else {
            return;
        };
        if self.pending_draws.is_empty() {
            return;
        }
        let device = &self.device;
        let encoder = self
            .encoder
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("xenos draw batch"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.color.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, targets.width as f32, RT_HEIGHT as f32, 0.0, 1.0);
            for d in self.pending_draws.drain(..) {
                pass.set_pipeline(&d.pipeline);
                pass.set_bind_group(0, &d.bind_group, &[d.consts_off, d.draw_off]);
                pass.set_scissor_rect(d.scissor[0], d.scissor[1], d.scissor[2], d.scissor[3]);
                pass.set_blend_constant(wgpu::Color {
                    r: d.blend_const[0],
                    g: d.blend_const[1],
                    b: d.blend_const[2],
                    a: d.blend_const[3],
                });
                pass.draw(d.vlist_first..d.vlist_first + d.vlist_len, 0..1);
            }
        }
        self.passes += 1;
    }

    /// Uploads staged uniform/storage arenas and submits the open command encoder.
    fn submit_encoder(&mut self) {
        self.encode_pending_draws();
        if !self.consts_stage.is_empty() {
            self.queue
                .write_buffer(&self.consts_buf, 0, &self.consts_stage);
            self.consts_stage.clear();
        }
        self.last_consts_gen = None;
        if !self.draw_stage.is_empty() {
            self.queue.write_buffer(&self.draw_buf, 0, &self.draw_stage);
            self.draw_stage.clear();
        }
        if !self.vdata_stage.is_empty() {
            self.queue
                .write_buffer(&self.vdata_buf, 0, &self.vdata_stage);
            self.vdata_stage.clear();
        }
        if !self.vlist_stage.is_empty() {
            let bytes = words_to_bytes(&self.vlist_stage);
            self.queue.write_buffer(&self.vlist_buf, 0, &bytes);
            self.vlist_stage.clear();
        }
        if let Some(e) = self.encoder.take() {
            self.queue.submit(Some(e.finish()));
        }
        self.passes = 0;
    }

    /// Submits the draws recorded so far.
    pub fn flush(&mut self) {
        self.submit_encoder();
    }

    fn tracing(&self) -> bool {
        trace_every().is_some_and(|n| self.stats.swaps.is_multiple_of(n))
    }

    fn skip(&mut self, why: &'static str) {
        if self.tracing() {
            eprintln!("[trace f{}]   skipped: {why}", self.stats.swaps);
        }
        *self.stats.skipped.entry(why).or_default() += 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_primitives(
        &mut self,
        regs: &[u32],
        mem: &GuestMemory,
        call: &DrawCall,
        vs: &[u32],
        ps: &[u32],
        vs_hash: u64,
        ps_hash: u64,
        alu_consts_gen: u64,
    ) {
        let start = Instant::now();
        self.draw_inner(regs, mem, call, vs, ps, vs_hash, ps_hash, alu_consts_gen);
        *self.stats.time.entry("draw").or_default() += start.elapsed();
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_inner(
        &mut self,
        regs: &[u32],
        mem: &GuestMemory,
        call: &DrawCall,
        vs: &[u32],
        ps: &[u32],
        vs_hash: u64,
        ps_hash_in: u64,
        alu_consts_gen: u64,
    ) {
        let pitch = regs[RB_SURFACE_INFO] & 0x3FFF;
        let (sx, sy) = msaa_scale(regs);
        let width = pitch * sx;
        if pitch == 0 || width > 8192 {
            return self.skip("surface pitch");
        }
        let faces = regs[PA_SU_SC_MODE_CNTL];
        if faces & 3 == 3 {
            return self.skip("both faces culled");
        }
        let edram_mode = regs[RB_MODECONTROL] & 7;
        let depth_info = regs[RB_DEPTH_INFO];
        let depth_base = depth_info & 0xFFF;
        let depth_format = (depth_info >> 16) & 1; // 0 = kD24S8, 1 = kD24FS8
        let dc = regs[RB_DEPTHCONTROL];
        let z_write = (dc & 2 != 0) && (dc & 4 != 0);
        let z_always = ((dc >> 4) & 7) == 7;
        let stencil_replace = (dc & 1 != 0)
            && ((dc >> 8) & 7) == 7
            && ((dc >> 14) & 7) == 2
            && ((regs[RB_STENCILREFMASK] >> 16) & 0xFF) != 0;
        // Xbox 360 D3DDevice::Clear writes 32-bit EDRAM color buffers via a 4x MSAA kDepthOnly
        // (mode 5) D24S8 pass: stencil occupies R (bits 0..7) and 24-bit depth occupies GBA
        // (bits 8..31) in the shared EDRAM tiles at `depth_base`.
        let depth_alias_clear =
            edram_mode == 5 && depth_format == 0 && ((z_write && z_always) || stencil_replace);
        if vs.is_empty() || (!depth_alias_clear && ps.is_empty()) {
            return self.skip("no shader");
        }
        if !matches!(call.prim, 4 | 5 | 6 | 8 | 13) {
            let key = (
                call.prim,
                vs_hash,
                ps_hash_in,
                regs[RB_SURFACE_INFO],
                regs[RB_COLOR_MASK],
            );
            let e = self.stats.unsupported.entry(key).or_default();
            *e = (e.0 + 1, e.1.max(call.count));
            return self.skip("primitive type");
        }
        let Some(indices) = read_indices(mem, call) else {
            return self.skip("index buffer");
        };
        let wide = matches!(call.index, IndexSource::Dma { wide: true, .. });
        let reset = ((faces >> 21) & 1 != 0)
            .then(|| regs[VGT_MULTI_PRIM_IB_RESET_INDX] & if wide { 0xFF_FFFF } else { 0xFFFF });
        let Some(mut vlist) = assemble(call.prim, &indices, reset) else {
            let key = (
                call.prim,
                vs_hash,
                ps_hash_in,
                regs[RB_SURFACE_INFO],
                regs[RB_COLOR_MASK],
            );
            let e = self.stats.unsupported.entry(key).or_default();
            *e = (e.0 + 1, e.1.max(call.count));
            return self.skip("primitive type");
        };
        if vlist.is_empty() {
            return self.skip("empty draw");
        }
        let offset = regs[VGT_INDX_OFFSET];
        vlist
            .iter_mut()
            .filter(|e| **e & 0x8000_0000 == 0)
            .for_each(|e| *e = e.wrapping_add(offset) & 0x00FF_FFFF);

        let Some((vs_mod, vs_t)) = self.shader(ShaderStage::Vertex, vs_hash, vs) else {
            return self.skip("vertex shader");
        };
        let (ps_hash, ps_mod, ps_t) = if depth_alias_clear {
            let empty_ps = Translated {
                stage: ShaderStage::Pixel,
                wgsl: D24S8_CLEAR_PS_WGSL.to_string(),
                textures: Vec::new(),
                vertex_fetch_consts: Vec::new(),
                vertex_fetch_slices: Vec::new(),
                writes_depth: false,
            };
            (D24S8_CLEAR_PS_HASH, self.d24s8_clear_ps.clone(), empty_ps)
        } else {
            let Some((pm, pt)) = self.shader(ShaderStage::Pixel, ps_hash_in, ps) else {
                return self.skip("pixel shader");
            };
            (ps_hash_in, pm, pt)
        };
        let Some(program) = self.program((vs_hash, &vs_t), (ps_hash, &ps_t)) else {
            return self.skip("texture bindings");
        };
        let (color_key, color_format, mask, blend_raw) = if depth_alias_clear {
            let fmt = wgpu::TextureFormat::Rgba8Unorm;
            let m = u32::from(stencil_replace) | if z_write && z_always { 0b1110 } else { 0 };
            ((depth_base, width, fmt), fmt, m, 1 | (1 << 16))
        } else {
            let color_info = regs[RB_COLOR_INFO[0]];
            let fmt = host_format((color_info >> 16) & 0xF);
            let m = if edram_mode == 5 {
                0
            } else {
                regs[RB_COLOR_MASK] & 0xF
            };
            (
                (color_info & 0xFFF, width, fmt),
                fmt,
                m,
                regs[RB_BLENDCONTROL0] & 0x1FFF_1FFF,
            )
        };
        let depth_key = (depth_base, width);
        let target = self.target_fmt(color_key.0, color_key.1, color_key.2);
        let depth = self.depth(depth_key.0, depth_key.1);
        let depth_control = if dc & 2 != 0 { dc & 0x76 } else { 0 };
        let faces_norm = if faces & 3 == 0 { 0 } else { faces & 7 };
        let blend_norm = if mask == 0 || blend_state(blend_raw).is_none() {
            1 | (1 << 16)
        } else {
            blend_raw
        };
        let key = PipelineKey {
            vs: vs_hash,
            ps: ps_hash,
            color: color_format,
            depth_control,
            blend: blend_norm,
            mask,
            faces: faces_norm,
        };
        let Some(pipeline) = self.pipeline(key, &vs_mod, &ps_mod, &program) else {
            return self.skip("pipeline");
        };
        let s = scissor(regs);
        let clamp = |v: i32, scale: u32, max: u32| (v.max(0) as u32 * scale).min(max);
        let (x0, y0) = (clamp(s[0], sx, width), clamp(s[1], sy, RT_HEIGHT));
        let (x1, y1) = (clamp(s[2], sx, width), clamp(s[3], sy, RT_HEIGHT));
        if x1 <= x0 || y1 <= y0 {
            return self.skip("empty scissor");
        }

        // Compute accessed vertex index bounds for tight guest vertex buffer slicing.
        let (mut min_vi, mut max_vi) = (u32::MAX, 0u32);
        for &e in &vlist {
            if e & 0x8000_0000 == 0 {
                min_vi = min_vi.min(e);
                max_vi = max_vi.max(e);
            }
        }
        struct VSlicePlan {
            k: usize,
            phys: u32,
            endian: u32,
            start_word: usize,
            word_count: usize,
        }
        let mut plans = Vec::with_capacity(program.vfetch.len());
        let mut needed_vdata_bytes = 0usize;
        for &k in &program.vfetch {
            let k_usize = k as usize;
            let (d0, d1) = (
                regs[FETCH_CONSTS + 2 * k_usize],
                regs[FETCH_CONSTS + 2 * k_usize + 1],
            );
            let words = ((d1 >> 2) & 0xFF_FFFF) as usize;
            if words > 1 << 22 {
                return self.skip("vertex buffer size");
            }
            let phys = d0 & 0x1FFF_FFFC;
            let endian = d1 & 3;
            let (start_word, word_count) = if min_vi <= max_vi
                && let Some(sl) = program.vfetch_slices.get(&k)
            {
                let start = (i64::from(min_vi) * i64::from(sl.stride) + i64::from(sl.min_offset))
                    .max(0) as usize;
                let end =
                    ((i64::from(max_vi) * i64::from(sl.stride) + i64::from(sl.max_end)).max(0)
                        as usize)
                        .min(words);
                if start < end && start <= i32::MAX as usize {
                    (start, end - start)
                } else {
                    (0, 0)
                }
            } else {
                (0, words)
            };
            needed_vdata_bytes += word_count * 4;
            plans.push(VSlicePlan {
                k: k_usize,
                phys,
                endian,
                start_word,
                word_count,
            });
        }

        // Resolve textures before checking arena flush so mid-frame blits encode cleanly in order.
        let mut bound = Vec::with_capacity(program.textures.len());
        let mut bound_fetch = Vec::new();
        let mut bg_tex_key = Vec::with_capacity(program.textures.len());
        let want_trace = (self.tracing() && trace_vs().is_none_or(|h| h == vs_hash))
            || trace_draws_range().is_some_and(|(a, b)| (a..b).contains(&self.stats.draws));
        for &(k, dim) in &program.textures {
            let f: [u32; 6] = std::array::from_fn(|i| regs[FETCH_CONSTS + 6 * k as usize + i]);
            let (view, view_id) = self.texture_view(mem, f, dim);
            let (sampler, smp_key) = self.sampler(f);
            bound.push((k, view, sampler));
            bg_tex_key.push((k, view_id, smp_key));
            if want_trace {
                bound_fetch.push(f);
            }
        }

        // Flush batch if any staging arena would overflow, and grow storage arenas if a single draw needs more.
        let reuse_consts_off = (alu_consts_gen != 0)
            .then_some(self.last_consts_gen)
            .flatten()
            .filter(|&(g, _)| g == alu_consts_gen)
            .map(|(_, off)| off);
        let needed_consts = if reuse_consts_off.is_some() {
            0
        } else {
            CONSTS_STRIDE
        };
        if self.consts_stage.len() + needed_consts > MAX_BATCH_DRAWS * CONSTS_STRIDE
            || self.draw_stage.len() + DRAW_STRIDE > MAX_BATCH_DRAWS * DRAW_STRIDE
            || self.vdata_stage.len() + needed_vdata_bytes > self.vdata_cap
            || self.vlist_stage.len() + vlist.len() > self.vlist_cap_words
        {
            self.submit_encoder();
        }
        if needed_vdata_bytes > self.vdata_cap {
            let new_cap = needed_vdata_bytes
                .next_power_of_two()
                .max(INITIAL_VDATA_BYTES);
            self.vdata_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("xenos vdata arena"),
                size: new_cap as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.vdata_cap = new_cap;
            self.bind_groups.clear();
        }
        if vlist.len() > self.vlist_cap_words {
            let new_words = vlist.len().next_power_of_two().max(INITIAL_VLIST_WORDS);
            self.vlist_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("xenos vlist arena"),
                size: (new_words * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.vlist_cap_words = new_words;
            self.bind_groups.clear();
        }

        let mut d = [0u32; 148];
        d[0..8].copy_from_slice(&regs[BOOL_CONSTS..BOOL_CONSTS + 8]);
        d[8..40].copy_from_slice(&regs[LOOP_CONSTS..LOOP_CONSTS + 32]);
        let vdata_draw_start = self.vdata_stage.len();
        for p in &plans {
            let base_word = (self.vdata_stage.len() / 4) as i32;
            d[40 + p.k] = (base_word - p.start_word as i32) as u32;
            if p.word_count > 0 {
                let start = self.vdata_stage.len();
                self.vdata_stage.resize(start + p.word_count * 4, 0);
                let dst = &mut self.vdata_stage[start..];
                mem.read_bytes_into(
                    mem.physical_to_virtual(p.phys.wrapping_add((p.start_word as u32) * 4)),
                    dst,
                );
                texture::swap_endian(dst, p.endian);
            }
        }
        self.stats.vertex_bytes += (self.vdata_stage.len() - vdata_draw_start) as u64;
        // Guest pixels cover the whole target; each one is sx x sy samples.
        let (scale, offset) = ndc_transform(regs, pitch, RT_HEIGHT / sy);
        for i in 0..4 {
            d[136 + i] = scale[i].to_bits();
            d[140 + i] = offset[i].to_bits();
        }
        let cc = regs[RB_COLORCONTROL];
        d[144] = if cc & 8 != 0 { cc & 7 } else { 7 };
        d[145] = regs[RB_ALPHA_REF];
        d[146] = (regs[PA_CL_VTE_CNTL] >> 8) & 7;
        d[147] = regs[RB_STENCILREFMASK] & 0xFF;

        let consts_off = if alu_consts_gen != 0
            && let Some((g, off)) = self.last_consts_gen
            && g == alu_consts_gen
        {
            off
        } else {
            let off = self.consts_stage.len() as u32;
            push_u32_le_slice(&mut self.consts_stage, &regs[ALU_CONSTS..FETCH_CONSTS]);
            self.last_consts_gen = (alu_consts_gen != 0).then_some((alu_consts_gen, off));
            off
        };
        let draw_off = self.draw_stage.len() as u32;
        push_u32_le_slice(&mut self.draw_stage, &d);
        self.draw_stage.resize(draw_off as usize + DRAW_STRIDE, 0);

        let vlist_first = self.vlist_stage.len() as u32;
        let vlist_len = vlist.len() as u32;
        for &e in &vlist {
            let mapped = if e & 0x8000_0000 != 0 {
                let k = (e & 0x0FFF_FFFF) + vlist_first;
                (e & 0xF000_0000) | (k & 0x0FFF_FFFF)
            } else {
                e
            };
            self.vlist_stage.push(mapped);
        }

        if self.bind_groups.len() > 4096 {
            self.bind_groups.clear();
        }
        let bg_key: BindGroupKey = (vs_hash, ps_hash, bg_tex_key);
        let group = self
            .bind_groups
            .entry(bg_key)
            .or_insert_with(|| {
                let mut entries = Vec::with_capacity(4 + 2 * bound.len());
                entries.push(wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.consts_buf,
                        offset: 0,
                        size: NonZeroU64::new(CONSTS_STRIDE as u64),
                    }),
                });
                entries.push(wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.draw_buf,
                        offset: 0,
                        size: NonZeroU64::new(DRAW_SIZE as u64),
                    }),
                });
                entries.push(wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.vdata_buf.as_entire_binding(),
                });
                entries.push(wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.vlist_buf.as_entire_binding(),
                });
                for (k, view, sampler) in &bound {
                    entries.push(wgpu::BindGroupEntry {
                        binding: 16 + 2 * k,
                        resource: wgpu::BindingResource::TextureView(view),
                    });
                    entries.push(wgpu::BindGroupEntry {
                        binding: 17 + 2 * k,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    });
                }
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("xenos draw"),
                    layout: &program.bgl,
                    entries: &entries,
                })
            })
            .clone();

        let traced = trace_draws_range().is_some_and(|(a, b)| (a..b).contains(&self.stats.draws));
        if traced || want_trace {
            let vdata_slice = &self.vdata_stage[vdata_draw_start..];
            let pos = |i: usize| {
                vdata_slice.get(4 * i..4 * i + 4).map_or(0.0, |b| {
                    f32::from_bits(u32::from_le_bytes(b.try_into().unwrap_or([0; 4])))
                })
            };
            let tex: Vec<String> = bound_fetch
                .iter()
                .map(|f| {
                    let t = TextureFetch::decode(*f);
                    format!(
                        "t(fmt {} {}x{} swz {:03X} base {:08X} clamp {:03o} tiled {})",
                        t.format,
                        t.width,
                        t.height,
                        t.swizzle,
                        t.base,
                        (f[0] >> 10) & 0x1FF,
                        t.tiled
                    )
                })
                .collect();
            eprintln!(
                "[xenos] draw {} prim {} n {} surf {:08X} mode {} mask {:X} blend {:08X} depth {:08X} colorctl {:08X} vte {:08X} clip {:08X} scissor [{x0} {y0} {x1} {y1}] vs {vs_hash:016x} ps {ps_hash:016x} v0 [{} {} {} {}] {tex:?}",
                self.stats.draws,
                call.prim,
                call.count,
                regs[RB_SURFACE_INFO],
                regs[RB_MODECONTROL],
                mask,
                regs[RB_BLENDCONTROL0],
                regs[RB_DEPTHCONTROL],
                regs[RB_COLORCONTROL],
                regs[PA_CL_VTE_CNTL],
                regs[0x2204],
                pos(0),
                pos(1),
                pos(2),
                pos(3)
            );
            let mut used: Vec<usize> = [&vs_t.wgsl, &ps_t.wgsl]
                .iter()
                .flat_map(|w| {
                    w.split("consts.c[")
                        .skip(1)
                        .filter_map(|r| r.split('u').next()?.parse().ok())
                })
                .collect();
            used.sort_unstable();
            used.dedup();
            let c: Vec<String> = used
                .iter()
                .filter(|&&i| ALU_CONSTS + 4 * i + 4 <= FETCH_CONSTS)
                .map(|&i| {
                    let v = regs[ALU_CONSTS + 4 * i..][..4]
                        .iter()
                        .map(|b| f32::from_bits(*b));
                    format!("c{i}={:?}", v.collect::<Vec<_>>())
                })
                .collect();
            let vport: Vec<f32> = regs[PA_CL_VPORT_XSCALE..][..6]
                .iter()
                .map(|b| f32::from_bits(*b))
                .collect();
            eprintln!(
                "    consts {} bools {:08X?} vport {vport:?}",
                c.join(" "),
                &regs[BOOL_CONSTS..BOOL_CONSTS + 8]
            );
            // Shaders that index constants by a0 read rows the list above misses: print the non-zero ones.
            if vs_t.wgsl.contains("+ a0) & 255u") {
                let rows: Vec<String> = (0..256)
                    .filter(|i| regs[ALU_CONSTS + 4 * *i..][..4].iter().any(|&w| w != 0))
                    .map(|i| {
                        format!(
                            "{i}:{:?}",
                            regs[ALU_CONSTS + 4 * i..][..4]
                                .iter()
                                .map(|b| f32::from_bits(*b))
                                .collect::<Vec<_>>()
                        )
                    })
                    .collect();
                eprintln!("    vs rows {}", rows.join(" "));
            }
            // First fetched vertices: x y z and the 4th word as hex, using the shader's fetch stride.
            let stride: Option<usize> = vs_t
                .wgsl
                .split(" + vi * ")
                .nth(1)
                .and_then(|r| r.split(')').next()?.parse().ok());
            if let (Some(stride), Some(&k)) = (stride, program.vfetch.first()) {
                let word = |i: i32| {
                    usize::try_from(i)
                        .ok()
                        .and_then(|u| self.vdata_stage.get(4 * u..4 * u + 4))
                        .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap_or([0; 4])))
                };
                let verts: Vec<String> = vlist
                    .iter()
                    .filter(|e| **e & 0x8000_0000 == 0)
                    .take(6)
                    .map(|&e| {
                        let b = d[40 + k as usize] as i32 + e as i32 * stride as i32;
                        let f = |i: i32| f32::from_bits(word(b + i));
                        format!("({} {} {} {:08X})", f(0), f(1), f(2), word(b + 3))
                    })
                    .collect();
                eprintln!("    verts {}", verts.join(" "));
            }
            for (hash, t) in [(vs_hash, &vs_t), (ps_hash, &ps_t)] {
                if self.traced_shaders.insert(hash) {
                    eprintln!("[wgsl {hash:016x}]\n{}", t.wgsl);
                }
            }
        }
        let blend = |i: usize| f64::from(f32::from_bits(regs[RB_BLEND_RED + i]));
        let same_target = self
            .pending_target
            .as_ref()
            .is_some_and(|t| t.color_key == color_key && t.depth_key == depth_key);
        if !same_target {
            self.encode_pending_draws();
            self.pending_target = Some(PassTargets {
                color_key,
                depth_key,
                color: target.clone(),
                depth: depth.clone(),
                width,
            });
        }
        self.pending_draws.push(PendingDraw {
            pipeline,
            bind_group: group,
            consts_off,
            draw_off,
            scissor: [x0, y0, x1 - x0, y1 - y0],
            blend_const: [blend(0), blend(1), blend(2), blend(3)],
            vlist_first,
            vlist_len,
        });
        self.stats.draws += 1;
        // Debugging aid: XENOS_DUMP_DRAWS=a-b keeps the render target after draws a..b.
        if dump_draws_range().is_some_and(|(a, b)| (a..b).contains(&(self.stats.draws - 1))) {
            let h = (720 * sy).min(RT_HEIGHT);
            let px = self.read_back(&target, [0, 0, width, h]);
            let rgba = px
                .iter()
                .flat_map(|c| [c[0], c[1], c[2], 1.0].map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8))
                .collect();
            let name = format!(
                "draw_{:05}_p{}_vs{vs_hash:016x}_ps{ps_hash:016x}",
                self.stats.draws - 1,
                call.prim
            );
            self.stats.snapshots.push((name, width, h, rgba));
        }
    }

    /// Translates and compiles a shader once; `None` (also cached) when it does not validate.
    fn shader(&mut self, stage: ShaderStage, hash: u64, dwords: &[u32]) -> Option<CompiledShader> {
        let pixel = stage == ShaderStage::Pixel;
        if let Some(s) = self.shaders.get(&(hash, pixel)) {
            return s.clone();
        }
        let t0 = Instant::now();
        let compiled = std::panic::catch_unwind(|| translate::translate(stage, dwords))
            .ok()
            .and_then(|t| {
                let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
                let module = self
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("xenos shader"),
                        source: wgpu::ShaderSource::Wgsl(t.wgsl.as_str().into()),
                    });
                match pollster::block_on(scope.pop()) {
                    None => Some((module, t)),
                    Some(e) => {
                        eprintln!("[xenos] {stage:?} shader {hash:016x} rejected: {e}");
                        None
                    }
                }
            });
        *self.stats.time.entry("shader compile").or_default() += t0.elapsed();
        self.shaders.insert((hash, pixel), compiled.clone());
        compiled
    }

    /// The bind group layout for a shader pair; `None` when both stages sample one fetch
    /// constant as different dimensions.
    fn program(&mut self, vs: (u64, &Translated), ps: (u64, &Translated)) -> Option<Program> {
        if let Some(p) = self.programs.get(&(vs.0, ps.0)) {
            return p.clone();
        }
        let mut textures: Vec<(u32, u32)> =
            vs.1.textures
                .iter()
                .chain(&ps.1.textures)
                .map(|t| (t.fetch_const, t.dimension))
                .collect();
        textures.sort_unstable();
        textures.dedup();
        let program = (!textures.windows(2).any(|w| w[0].0 == w[1].0)).then(|| {
            let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
            let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
                binding,
                visibility,
                ty,
                count: None,
            };
            let uniform = |size: usize| wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: NonZeroU64::new(size as u64),
            };
            let storage = wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            };
            let mut entries = vec![
                entry(0, both, uniform(CONSTS_STRIDE)),
                entry(1, both, uniform(DRAW_SIZE)),
                entry(2, wgpu::ShaderStages::VERTEX, storage),
                entry(3, wgpu::ShaderStages::VERTEX, storage),
            ];
            for &(k, dim) in &textures {
                let ty = wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: view_dimension(dim),
                    multisampled: false,
                };
                entries.push(entry(16 + 2 * k, both, ty));
                entries.push(entry(
                    17 + 2 * k,
                    both,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ));
            }
            let bgl = self
                .device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("xenos program"),
                    entries: &entries,
                });
            let layout = self
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("xenos program"),
                    bind_group_layouts: &[Some(&bgl)],
                    immediate_size: 0,
                });
            let vfetch_slices =
                vs.1.vertex_fetch_slices
                    .iter()
                    .map(|&s| (s.fetch_const, s))
                    .collect();
            Program {
                layout,
                bgl,
                textures,
                vfetch: vs.1.vertex_fetch_consts.clone(),
                vfetch_slices,
            }
        });
        self.programs.insert((vs.0, ps.0), program.clone());
        program
    }

    fn pipeline(
        &mut self,
        key: PipelineKey,
        vs: &wgpu::ShaderModule,
        ps: &wgpu::ShaderModule,
        program: &Program,
    ) -> Option<wgpu::RenderPipeline> {
        if let Some(p) = self.pipelines.get(&key) {
            return p.clone();
        }
        let t0 = Instant::now();
        let dc = key.depth_control;
        let z = dc & 2 != 0;
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("xenos pipeline"),
                layout: Some(&program.layout),
                vertex: wgpu::VertexState {
                    module: vs,
                    entry_point: Some("main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: ps,
                    entry_point: Some("main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: key.color,
                        blend: blend_state(key.blend),
                        write_mask: wgpu::ColorWrites::from_bits_truncate(key.mask),
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: if key.faces & 4 != 0 {
                        wgpu::FrontFace::Cw
                    } else {
                        wgpu::FrontFace::Ccw
                    },
                    cull_mode: match key.faces & 3 {
                        1 => Some(wgpu::Face::Front),
                        2 => Some(wgpu::Face::Back),
                        _ => None,
                    },
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(z && dc & 4 != 0),
                    depth_compare: Some(if z {
                        compare_function(dc >> 4)
                    } else {
                        wgpu::CompareFunction::Always
                    }),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
        let pipeline = match pollster::block_on(scope.pop()) {
            None => Some(pipeline),
            Some(e) => {
                eprintln!(
                    "[xenos] pipeline {:016x}/{:016x} rejected: {e}",
                    key.vs, key.ps
                );
                None
            }
        };
        *self.stats.time.entry("shader compile").or_default() += t0.elapsed();
        self.pipelines.insert(key, pipeline.clone());
        pipeline
    }

    /// The host render target for an EDRAM color surface; `pitch` x [`RT_HEIGHT`] pixels.
    fn target(&mut self, base: u32, pitch: u32, format: u32) -> Target {
        self.target_fmt(base, pitch, host_format(format))
    }

    fn target_fmt(&mut self, base: u32, pitch: u32, format: wgpu::TextureFormat) -> Target {
        let device = &self.device;
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST;
        self.targets
            .entry((base, pitch, format))
            .or_insert_with(|| make_texture(device, pitch, RT_HEIGHT, format, usage))
            .clone()
    }

    fn depth(&mut self, base: u32, pitch: u32) -> Target {
        let device = &self.device;
        self.depths
            .entry((base, pitch))
            .or_insert_with(|| {
                make_texture(
                    device,
                    pitch,
                    RT_HEIGHT,
                    DEPTH_FORMAT,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                )
            })
            .clone()
    }

    /// A guest texture as a host view and unique texture id: uploaded again only when its bytes changed.
    fn texture_view(
        &mut self,
        mem: &GuestMemory,
        f: [u32; 6],
        dim: u32,
    ) -> (wgpu::TextureView, u64) {
        let base = f[1] & 0xFFFF_F000;
        let hits_resolve = self.resolved.values().any(|r| {
            let (lo, hi) = r.range();
            base >= lo && base < hi
        });
        let t = TextureFetch::decode(f);
        let fallback = |s: &mut Self| {
            *s.stats
                .fallback_textures
                .entry((t.format, dim))
                .or_default() += 1;
            s.placeholders[dim.saturating_sub(1).min(2) as usize].clone()
        };
        let dim_matches = match dim {
            1 => t.dimension <= 1,
            2 => t.dimension == 2,
            3 => t.dimension == 3,
            _ => false,
        };
        if !dim_matches {
            return fallback(self);
        }
        if !hits_resolve
            && let Some(c) = self.textures.get_mut(&f)
            && c.epoch == self.cpu_epoch
            && c.source == 0
        {
            c.last_used = self.stats.swaps;
            return (c.target.view.clone(), c.target.id);
        }
        if dim == 1
            && let Some(view) = self.resolved_view(f, &t)
        {
            return view;
        }
        self.write_pending_resolves(mem, Some(&t));
        let Some(len) = t.guest_extent() else {
            return fallback(self);
        };
        let layers = t.layers();
        let bad_dims = t.width == 0
            || t.height == 0
            || t.width > 8192
            || t.height > 8192
            || (dim == 2 && (t.width > 2048 || t.height > 2048 || layers > 2048))
            || (dim == 3 && (t.width != t.height || layers != 6));
        if bad_dims {
            return fallback(self);
        }
        // Zero-copy hash directly over guest RAM before touching `tex_scratch`: unchanged static
        // textures skip the multi-megabyte guest-to-scratch copy on every frame.
        let va = mem.physical_to_virtual(t.base);
        let hash = mem.hash_bytes_at(va, len);
        if let Some(c) = self.textures.get_mut(&f)
            && c.hash == hash
            && c.source == 0
        {
            c.epoch = self.cpu_epoch;
            c.last_used = self.stats.swaps;
            return (c.target.view.clone(), c.target.id);
        }
        self.tex_scratch.resize(len, 0);
        mem.read_bytes_into(va, &mut self.tex_scratch);
        let start = Instant::now();
        // k_16 and k_24_8/k_24_8_FLOAT keep full precision where the device can filter floats.
        let (format, bpp, pixels) = match self
            .device
            .features()
            .contains(wgpu::Features::FLOAT32_FILTERABLE)
            .then(|| {
                texture::k16_to_rgba32f(&self.tex_scratch, &t)
                    .or_else(|| texture::d24_to_rgba32f(&self.tex_scratch, &t))
            })
            .flatten()
        {
            Some(p) => (wgpu::TextureFormat::Rgba32Float, 16, Some(p)),
            None => (
                wgpu::TextureFormat::Rgba8Unorm,
                4,
                texture::to_rgba8(&self.tex_scratch, &t),
            ),
        };
        let Some(rgba) = pixels.filter(|p| p.len() == (t.width * t.height * layers * bpp) as usize)
        else {
            return fallback(self);
        };
        *self.stats.uploads.entry(t.format).or_default() += 1;
        *self.stats.time.entry("texture decode").or_default() += start.elapsed();
        let usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC;
        // Same size and format: rewrite the texture in place, so bind groups keep pointing at it and
        // a new one per video frame does not pile up in GPU memory.
        let reuse = self.textures.get(&f).map(|c| c.target.clone()).filter(|d| {
            (
                d.tex.width(),
                d.tex.height(),
                d.tex.depth_or_array_layers(),
                d.tex.format(),
            ) == (t.width, t.height, layers, format)
                && d.tex.usage().contains(wgpu::TextureUsages::COPY_DST)
        });
        let tex = match reuse {
            Some(d) => {
                // The queue write lands before unsubmitted draws, which sample the old texels.
                self.submit_encoder();
                d
            }
            None => make_texture_dim(
                &self.device,
                t.width,
                t.height,
                layers,
                view_dimension(dim),
                format,
                usage,
            ),
        };
        self.queue.write_texture(
            tex.tex.as_image_copy(),
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(t.width * bpp),
                rows_per_image: Some(t.height),
            },
            wgpu::Extent3d {
                width: t.width,
                height: t.height,
                depth_or_array_layers: layers,
            },
        );
        let tex_bytes =
            (t.width as usize) * (t.height as usize) * (layers as usize) * (bpp as usize);
        if let Some(old) = self.textures.insert(
            f,
            CachedTexture {
                hash,
                epoch: self.cpu_epoch,
                last_used: self.stats.swaps,
                bytes: tex_bytes,
                target: tex.clone(),
                source: 0,
            },
        ) {
            self.cached_tex_bytes = self.cached_tex_bytes.saturating_sub(old.bytes);
        }
        self.cached_tex_bytes = self.cached_tex_bytes.saturating_add(tex_bytes);
        (tex.view, tex.id)
    }

    /// The fetch `f` of a resolve kept on the GPU with the same base, size and pitch, its channels
    /// arranged as the guest memory path would (ADR-018).
    fn resolved_view(&mut self, f: [u32; 6], t: &TextureFetch) -> Option<(wgpu::TextureView, u64)> {
        let r = self.resolved.get(&t.base)?;
        let pitch = t.pitch.max(t.width).next_multiple_of(32);
        if t.format != 6 || !t.tiled || (t.width, t.height, pitch) != (r.w, r.h, r.pitch) {
            return None;
        }
        let (generation, src, info) = (r.generation, r.target.clone(), r.dest[2]);
        let epoch = self.cpu_epoch;
        if let Some(c) = self.textures.get_mut(&f)
            && c.source == generation
        {
            c.epoch = epoch;
            c.last_used = self.stats.swaps;
            return Some((c.target.view.clone(), c.target.id));
        }
        let reuse = self.textures.get(&f).map(|c| c.target.clone()).filter(|d| {
            (d.tex.width(), d.tex.height()) == (t.width, t.height)
                && d.tex
                    .usage()
                    .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        });
        let usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC;
        let dst = reuse.unwrap_or_else(|| {
            make_texture(
                &self.device,
                t.width,
                t.height,
                wgpu::TextureFormat::Rgba8Unorm,
                usage,
            )
        });
        self.blit(&src, &dst, resolve_swizzle(info, t));
        if let Some(old) = self.textures.insert(
            f,
            CachedTexture {
                hash: 0,
                epoch,
                last_used: self.stats.swaps,
                bytes: 0,
                target: dst.clone(),
                source: generation,
            },
        ) {
            self.cached_tex_bytes = self.cached_tex_bytes.saturating_sub(old.bytes);
        }
        Some((dst.view, dst.id))
    }

    /// Draws `src` into `dst` texel for texel, output channel `i` taken from `perm[i]` (0-3 a
    /// source channel, 4 zero, 5 one).
    fn blit(&mut self, src: &Target, dst: &Target, perm: [u8; 4]) {
        self.encode_pending_draws();
        let device = &self.device;
        let pipeline = self
            .blits
            .entry(perm)
            .or_insert_with(|| {
                let pick =
                    |p: u8| ["c.r", "c.g", "c.b", "c.a", "0.0", "1.0"][usize::from(p.min(5))];
                let wgsl = format!(
                    "@group(0) @binding(0) var t: texture_2d<f32>;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}}
@fragment fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{
    let c = textureLoad(t, vec2<i32>(pos.xy), 0);
    return vec4<f32>({}, {}, {}, {});
}}",
                    pick(perm[0]),
                    pick(perm[1]),
                    pick(perm[2]),
                    pick(perm[3])
                );
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("xenos resolve blit"),
                    source: wgpu::ShaderSource::Wgsl(wgsl.into()),
                });
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("xenos resolve blit"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some("fs"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .clone();
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("xenos resolve blit"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&src.view),
            }],
        });
        let encoder = self
            .encoder
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("xenos resolve blit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &dst.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Writes the resolves still on the GPU to guest memory: those the bytes of `only` touch, or
    /// all of them.
    fn write_pending_resolves(&mut self, mem: &GuestMemory, only: Option<&TextureFetch>) {
        let range = only.map(|t| (t.base, t.base + t.guest_extent().unwrap_or(0) as u32));
        let due: Vec<u32> = self
            .resolved
            .iter()
            .filter(|(_, r)| {
                r.pending && range.is_none_or(|(lo, hi)| r.range().0 < hi && lo < r.range().1)
            })
            .map(|(&base, _)| base)
            .collect();
        for &base in &due {
            let Some(r) = self.resolved.get_mut(&base) else {
                continue;
            };
            r.pending = false;
            let (target, w, h, dest) = (r.target.clone(), r.w, r.h, r.dest);
            let (bytes, _) = self.read_back_raw(&target, [0, 0, w, h]);
            let mut regs = vec![0u32; crate::REGISTER_FILE_SIZE];
            [
                regs[RB_COPY_DEST_BASE],
                regs[RB_COPY_DEST_PITCH],
                regs[RB_COPY_DEST_INFO],
            ] = dest;
            write_resolve(mem, &regs, [0, 0, w, h], Texels::Rgba8(&bytes));
            *self
                .stats
                .skipped
                .entry("resolve written to memory late")
                .or_default() += 1;
        }
        if !due.is_empty() {
            self.cpu_epoch += 1;
        }
    }

    /// Writes every resolve still on the GPU to guest memory.
    pub fn sync_resolves(&mut self, mem: &GuestMemory) {
        self.write_pending_resolves(mem, None);
    }

    /// The texels a draw samples through fetch constant `f`, read back.
    #[cfg(test)]
    fn texels(&mut self, mem: &GuestMemory, f: [u32; 6]) -> Option<Vec<u8>> {
        let _ = self.texture_view(mem, f, 1);
        let target = self.textures.get(&f)?.target.clone();
        let (w, h) = (target.tex.width(), target.tex.height());
        Some(self.read_back_raw(&target, [0, 0, w, h]).0)
    }

    fn sampler(&mut self, f: [u32; 6]) -> (wgpu::Sampler, u32) {
        // Clamp x/y/z, mag/min filter, border color (fetch dword 5 bits 0-1).
        let key = ((f[0] >> 10) & 0x1FF) | ((f[3] >> 19) & 0xF) << 9 | (f[5] & 3) << 13;
        let device = &self.device;
        let border = device
            .features()
            .contains(wgpu::Features::ADDRESS_MODE_CLAMP_TO_BORDER);
        let smp = self
            .samplers
            .entry(key)
            .or_insert_with(|| {
                // shortcut: the mirror-once and halfway modes clamp to the edge; add them if a
                // texture shows wrong.
                let address = |m: u32| match m & 7 {
                    0 => wgpu::AddressMode::Repeat,
                    1 => wgpu::AddressMode::MirrorRepeat,
                    6 if border => wgpu::AddressMode::ClampToBorder,
                    _ => wgpu::AddressMode::ClampToEdge,
                };
                // shortcut: the two YCbCr blacks read as transparent black.
                let border_color = if key >> 13 == 1 {
                    wgpu::SamplerBorderColor::OpaqueWhite
                } else {
                    wgpu::SamplerBorderColor::TransparentBlack
                };
                let filter = |m: u32| {
                    if m & 3 == 0 {
                        wgpu::FilterMode::Nearest
                    } else {
                        wgpu::FilterMode::Linear
                    }
                };
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("xenos sampler"),
                    address_mode_u: address(key),
                    address_mode_v: address(key >> 3),
                    address_mode_w: address(key >> 6),
                    mag_filter: filter(key >> 9),
                    min_filter: filter(key >> 11),
                    border_color: Some(border_color),
                    ..Default::default()
                })
            })
            .clone();
        (smp, key)
    }

    /// `RB_MODECONTROL` copy: the render target rectangle to guest memory, then the clears.
    fn resolve(&mut self, regs: &[u32], mem: &GuestMemory) {
        let start = Instant::now();
        self.resolve_inner(regs, mem);
        *self.stats.time.entry("resolve").or_default() += start.elapsed();
    }

    fn resolve_inner(&mut self, regs: &[u32], mem: &GuestMemory) {
        let (f0, f1) = (regs[FETCH_CONSTS], regs[FETCH_CONSTS + 1]);
        let verts = (f0 & 3 == 3 && (f1 >> 2) & 0xFF_FFFF == 6).then(|| {
            let mut b = mem.read_bytes(mem.physical_to_virtual(f0 & 0x1FFF_FFFC), 24);
            texture::swap_endian(&mut b, f1 & 3);
            std::array::from_fn(|i| {
                f32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]])
            })
        });
        let rect = resolve_rect(regs, verts);
        if rect[2] <= rect[0] || rect[3] <= rect[1] {
            return self.skip("empty resolve");
        }
        let (sx, sy) = msaa_scale(regs);
        // The rectangle in host samples.
        let hr = [rect[0] * sx, rect[1] * sy, rect[2] * sx, rect[3] * sy];
        if hr[3] > RT_HEIGHT {
            return self.skip("resolve below the render target");
        }
        let width = (regs[RB_SURFACE_INFO] & 0x3FFF) * sx;
        let cc = regs[RB_COPY_CONTROL];
        let src = (cc & 7) as usize;
        let color = (src < 4).then(|| {
            let info = regs[RB_COLOR_INFO[src]];
            self.target(info & 0xFFF, width, (info >> 16) & 0xF)
        });
        match &color {
            Some(target)
                if (cc >> 20) & 3 <= 1
                    && !self.readback_resolves
                    && keeps_on_gpu(regs, target, rect, sx * sy) =>
            {
                self.resolve_on_gpu(regs, target, rect);
            }
            Some(target) if (cc >> 20) & 3 <= 1 => {
                self.resolved.remove(&regs[RB_COPY_DEST_BASE]);
                let (bytes, format) = self.read_back_raw(target, hr);
                let write = Instant::now();
                let ok = if format == wgpu::TextureFormat::Rgba8Unorm && sx * sy == 1 {
                    let ok = write_resolve(mem, regs, rect, Texels::Rgba8(&bytes));
                    if rect[0] == 0 && rect[1] == 0 {
                        let mut rgba = bytes;
                        rgba.as_chunks_mut::<4>()
                            .0
                            .iter_mut()
                            .for_each(|p| p[3] = 255);
                        self.last_frame = Some((regs[RB_COPY_DEST_BASE], rect[2], rect[3], rgba));
                    }
                    ok
                } else {
                    let texels = downsample(&decode_texels(&bytes, format), hr[2] - hr[0], sx, sy);
                    write_resolve(mem, regs, rect, Texels::Float(&texels))
                };
                *self.stats.time.entry("resolve write").or_default() += write.elapsed();
                if !ok {
                    self.skip("resolve format");
                }
                self.cpu_epoch += 1;
            }
            Some(_) => {}
            None if src == 4 && (cc >> 20) & 3 <= 1 => {
                self.resolved.remove(&regs[RB_COPY_DEST_BASE]);
                let depth = self.depth(regs[RB_DEPTH_INFO] & 0xFFF, width);
                let raw = self.read_back_depth(&depth, hr);
                let write = Instant::now();
                let samples = downsample_depth(&raw, hr[2] - hr[0], sx, sy, (cc >> 4) & 7);
                let ok = write_depth_resolve(mem, regs, rect, &samples);
                *self.stats.time.entry("resolve write").or_default() += write.elapsed();
                if !ok {
                    self.skip("depth resolve format");
                }
                self.cpu_epoch += 1;
            }
            None if src == 4 => {}
            None => self.skip("resolve source"),
        }
        if cc & 1 << 8 != 0
            && let Some(target) = &color
        {
            self.flush();
            let (w, h) = (hr[2] - hr[0], hr[3] - hr[1]);
            let bpp = target.tex.format().block_copy_size(None).unwrap_or(4);
            let value = if bpp == 4 {
                regs[RB_COLOR_CLEAR].to_le_bytes()
            } else {
                [0; 4]
            };
            let total = (w * h * bpp) as usize;
            self.tex_scratch.resize(total, 0);
            for chunk in self.tex_scratch.as_chunks_mut::<4>().0 {
                chunk.copy_from_slice(&value);
            }
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &target.tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: hr[0],
                        y: hr[1],
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &self.tex_scratch,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * bpp),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }
        if cc & 1 << 9 != 0 {
            self.encode_pending_draws();
            // shortcut: clears the whole depth surface, not only the resolve rectangle.
            let depth = self.depth(regs[RB_DEPTH_INFO] & 0xFFF, width);
            let clear = regs[RB_DEPTH_CLEAR];
            let device = &self.device;
            let encoder = self
                .encoder
                .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("xenos depth clear"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear((clear >> 8) as f32 / 16_777_215.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear & 0xFF),
                        store: wgpu::StoreOp::Store,
                    }),
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        }
        self.stats.resolves += 1;
    }

    /// Copies the resolve rectangle into the texture kept for its destination (ADR-018).
    fn resolve_on_gpu(&mut self, regs: &[u32], target: &Target, rect: [u32; 4]) {
        self.encode_pending_draws();
        let (w, h) = (rect[2], rect[3]);
        let base = regs[RB_COPY_DEST_BASE];
        let reuse = self
            .resolved
            .get(&base)
            .filter(|r| (r.w, r.h) == (w, h))
            .map(|r| r.target.clone());
        let usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST;
        let copy = reuse.unwrap_or_else(|| {
            make_texture(&self.device, w, h, wgpu::TextureFormat::Rgba8Unorm, usage)
        });
        let device = &self.device;
        let encoder = self
            .encoder
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
        encoder.copy_texture_to_texture(
            target.tex.as_image_copy(),
            copy.tex.as_image_copy(),
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.resolve_gen += 1;
        let pitch = (regs[RB_COPY_DEST_PITCH] & 0x3FFF).next_multiple_of(32);
        let dest = [base, regs[RB_COPY_DEST_PITCH], regs[RB_COPY_DEST_INFO]];
        self.resolved.insert(
            base,
            Resolved {
                target: copy,
                w,
                h,
                pitch,
                dest,
                generation: self.resolve_gen,
                pending: true,
            },
        );
    }

    /// Extracts `(depth_f32, stencil_u8)` from `Depth24PlusStencil8` into an `Rg32Uint` texture
    /// (WebGPU forbids direct `DepthOnly` buffer copies from `Depth24PlusStencil8`) and reads it back.
    fn read_back_depth(&mut self, depth: &Target, r: [u32; 4]) -> Vec<(f32, u8)> {
        self.encode_pending_draws();
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        let device = &self.device;
        let pipeline = self
            .depth_extract_pipeline
            .get_or_insert_with(|| {
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("xenos depth extract"),
                    source: wgpu::ShaderSource::Wgsl(DEPTH_EXTRACT_WGSL.into()),
                });
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("xenos depth extract"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some("fs"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: wgpu::TextureFormat::Rg32Uint,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .clone();
        let depth_view = depth.tex.create_view(&wgpu::TextureViewDescriptor {
            label: Some("xenos depth aspect"),
            aspect: wgpu::TextureAspect::DepthOnly,
            ..Default::default()
        });
        let stencil_view = depth.tex.create_view(&wgpu::TextureViewDescriptor {
            label: Some("xenos stencil aspect"),
            aspect: wgpu::TextureAspect::StencilOnly,
            ..Default::default()
        });
        let rect_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("xenos depth rect"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let origin_bytes: [u8; 16] = [
            (r[0] as i32).to_le_bytes(),
            (r[1] as i32).to_le_bytes(),
            [0; 4],
            [0; 4],
        ]
        .concat()
        .try_into()
        .unwrap();
        self.queue.write_buffer(&rect_buf, 0, &origin_bytes);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("xenos depth extract"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&stencil_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: rect_buf.as_entire_binding(),
                },
            ],
        });
        let extract = make_texture(
            device,
            w,
            h,
            wgpu::TextureFormat::Rg32Uint,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let encoder = self
            .encoder
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("xenos depth extract"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &extract.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        let (bytes, _) = self.read_back_raw(&extract, [0, 0, w, h]);
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| {
                (
                    f32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                    u32::from_le_bytes([c[4], c[5], c[6], c[7]]) as u8,
                )
            })
            .collect()
    }

    /// Waits for the GPU and reads a render target rectangle as linear RGBA floats.
    fn read_back(&mut self, target: &Target, r: [u32; 4]) -> Vec<[f32; 4]> {
        let (bytes, format) = self.read_back_raw(target, r);
        decode_texels(&bytes, format)
    }

    /// Waits for the GPU and reads a render target rectangle: tightly packed texels and their format.
    fn read_back_raw(&mut self, target: &Target, r: [u32; 4]) -> (Vec<u8>, wgpu::TextureFormat) {
        self.encode_pending_draws();
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        let format = target.tex.format();
        let bpp = format.block_copy_size(None).unwrap_or(4);
        let row = (w * bpp).next_multiple_of(256);
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("xenos resolve"),
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let device = &self.device;
        let encoder = self
            .encoder
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.tex,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: r[0],
                    y: r[1],
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.submit_encoder();
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let wait = Instant::now();
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        *self.stats.time.entry("gpu wait").or_default() += wait.elapsed();
        let mut out = Vec::with_capacity((w * h * bpp) as usize);
        if let Ok(Ok(())) = rx.recv()
            && let Ok(mapped) = slice.get_mapped_range()
        {
            for y in 0..h {
                out.extend_from_slice(&mapped[(y * row) as usize..][..(w * bpp) as usize]);
            }
        }
        buf.unmap();
        out.resize((w * h * bpp) as usize, 0);
        (out, format)
    }
}

/// Whether a color resolve can stay on the GPU (ADR-018): 1x RGBA8 into a k_8_8_8_8 texture at
/// its origin, without exponent bias.
fn keeps_on_gpu(regs: &[u32], target: &Target, rect: [u32; 4], samples: u32) -> bool {
    let info = regs[RB_COPY_DEST_INFO];
    let exp_bias = ((info >> 16) as i32) << 26 >> 26;
    samples == 1
        && target.tex.format() == wgpu::TextureFormat::Rgba8Unorm
        && (info >> 7) & 0x3F == 6
        && exp_bias == 0
        && info & 7 <= 3
        && rect[0] == 0
        && rect[1] == 0
        && regs[RB_COPY_DEST_BASE] & 0xFFF == 0
        && rect[2] <= (regs[RB_COPY_DEST_PITCH] & 0x3FFF).next_multiple_of(32)
}

/// Where each channel of a fetch `t` of an 8888 resolve with `RB_COPY_DEST_INFO` `info` comes from:
/// render target channel 0-3, 4 for zero or 5 for one. Runs the guest memory path (`order_8888`,
/// then `to_rgba8`) on one probe texel.
fn resolve_swizzle(info: u32, t: &TextureFetch) -> [u8; 4] {
    let probe = [1u8, 2, 3, 4];
    let guest = order_8888((info >> 24) & 1 != 0, info & 7).map(|k| probe[k]);
    let one = TextureFetch {
        width: 1,
        height: 1,
        packed_mips: false,
        ..*t
    };
    texture::to_rgba8(&guest, &one)
        .and_then(|v| <[u8; 4]>::try_from(v).ok())
        .map_or([0, 1, 2, 3], |v| {
            v.map(|c| match c {
                0 => 4,
                255 => 5,
                c => c - 1,
            })
        })
}

/// Averages each `sx` x `sy` block of samples (rows of `w` samples) into one pixel.
fn downsample(samples: &[[f32; 4]], w: u32, sx: u32, sy: u32) -> Vec<[f32; 4]> {
    if sx * sy == 1 {
        return samples.to_vec();
    }
    let (w, sx, sy) = (w as usize, sx as usize, sy as usize);
    let h = samples.len() / w;
    let n = (sx * sy) as f32;
    let mut out = Vec::with_capacity(samples.len() / (sx * sy));
    for y in (0..h).step_by(sy) {
        for x in (0..w).step_by(sx) {
            let mut c = [0.0; 4];
            for s in (0..sy).flat_map(|j| (0..sx).map(move |i| samples[(y + j) * w + x + i])) {
                (0..4).for_each(|k| c[k] += s[k] / n);
            }
            out.push(c);
        }
    }
    out
}

/// EDRAM color formats (`RB_COLOR_INFO` bits 16-19) on the host.
fn host_format(format: u32) -> wgpu::TextureFormat {
    match format {
        0 | 1 => wgpu::TextureFormat::Rgba8Unorm,
        2 | 10 => wgpu::TextureFormat::Rgb10a2Unorm,
        _ => wgpu::TextureFormat::Rgba16Float,
    }
}

fn make_texture(
    device: &wgpu::Device,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> Target {
    make_texture_dim(
        device,
        w,
        h,
        1,
        wgpu::TextureViewDimension::D2,
        format,
        usage,
    )
}

fn make_texture_dim(
    device: &wgpu::Device,
    w: u32,
    h: u32,
    layers: u32,
    view_dim: wgpu::TextureViewDimension,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> Target {
    let dimension = match view_dim {
        wgpu::TextureViewDimension::D3 => wgpu::TextureDimension::D3,
        _ => wgpu::TextureDimension::D2,
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("xenos texture"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: if view_dim == wgpu::TextureViewDimension::D2 {
            None
        } else {
            Some(view_dim)
        },
        ..Default::default()
    });
    Target {
        id: alloc_tex_id(),
        tex,
        view,
    }
}

fn placeholder(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    dim: wgpu::TextureViewDimension,
) -> wgpu::TextureView {
    let (layers, dimension) = match dim {
        wgpu::TextureViewDimension::D3 => (1, wgpu::TextureDimension::D3),
        wgpu::TextureViewDimension::Cube => (6, wgpu::TextureDimension::D2),
        _ => (1, wgpu::TextureDimension::D2),
    };
    let size = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: layers,
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("xenos placeholder"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let white = vec![255u8; 4 * layers as usize];
    queue.write_texture(
        tex.as_image_copy(),
        &white,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        size,
    );
    tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(dim),
        ..Default::default()
    })
}

fn view_dimension(dim: u32) -> wgpu::TextureViewDimension {
    match dim {
        2 => wgpu::TextureViewDimension::D3,
        3 => wgpu::TextureViewDimension::Cube,
        _ => wgpu::TextureViewDimension::D2,
    }
}

fn compare_function(f: u32) -> wgpu::CompareFunction {
    match f & 7 {
        0 => wgpu::CompareFunction::Never,
        1 => wgpu::CompareFunction::Less,
        2 => wgpu::CompareFunction::Equal,
        3 => wgpu::CompareFunction::LessEqual,
        4 => wgpu::CompareFunction::Greater,
        5 => wgpu::CompareFunction::NotEqual,
        6 => wgpu::CompareFunction::GreaterEqual,
        _ => wgpu::CompareFunction::Always,
    }
}

fn blend_factor(f: u32) -> wgpu::BlendFactor {
    use wgpu::BlendFactor as B;
    match f {
        0 => B::Zero,
        4 => B::Src,
        5 => B::OneMinusSrc,
        6 => B::SrcAlpha,
        7 => B::OneMinusSrcAlpha,
        8 => B::Dst,
        9 => B::OneMinusDst,
        10 => B::DstAlpha,
        11 => B::OneMinusDstAlpha,
        12 | 14 => B::Constant,
        13 | 15 => B::OneMinusConstant,
        16 => B::SrcAlphaSaturated,
        _ => B::One,
    }
}

/// `RB_BLENDCONTROL`: `None` for one/zero/add, which writes the source unchanged.
fn blend_state(b: u32) -> Option<wgpu::BlendState> {
    if b == 1 | 1 << 16 {
        return None;
    }
    let component = |b: u32| {
        let operation = match (b >> 5) & 7 {
            1 => wgpu::BlendOperation::Subtract,
            2 => wgpu::BlendOperation::Min,
            3 => wgpu::BlendOperation::Max,
            4 => wgpu::BlendOperation::ReverseSubtract,
            _ => wgpu::BlendOperation::Add,
        };
        let minmax = matches!(
            operation,
            wgpu::BlendOperation::Min | wgpu::BlendOperation::Max
        );
        wgpu::BlendComponent {
            src_factor: if minmax {
                wgpu::BlendFactor::One
            } else {
                blend_factor(b & 0x1F)
            },
            dst_factor: if minmax {
                wgpu::BlendFactor::One
            } else {
                blend_factor((b >> 8) & 0x1F)
            },
            operation,
        }
    };
    Some(wgpu::BlendState {
        color: component(b & 0xFFFF),
        alpha: component(b >> 16),
    })
}

fn read_indices(mem: &GuestMemory, call: &DrawCall) -> Option<Vec<u32>> {
    match call.index {
        IndexSource::Auto => Some((0..call.count).collect()),
        IndexSource::Dma { phys, wide, endian } => {
            let size = if wide { 4 } else { 2 };
            let mut b = mem.read_bytes(mem.physical_to_virtual(phys), call.count as usize * size);
            texture::swap_endian(&mut b, endian);
            Some(if wide {
                b.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect()
            } else {
                b.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u32::from(u16::from_le_bytes([c[0], c[1]])))
                    .collect()
            })
        }
    }
}

fn decode_texels(bytes: &[u8], format: wgpu::TextureFormat) -> Vec<[f32; 4]> {
    let bpp = format.block_copy_size(None).unwrap_or(4) as usize;
    bytes
        .chunks_exact(bpp)
        .map(|t| decode_texel(format, t))
        .collect()
}

fn decode_texel(format: wgpu::TextureFormat, t: &[u8]) -> [f32; 4] {
    match format {
        wgpu::TextureFormat::Rgba16Float => std::array::from_fn(|i| {
            texture::half_to_f32(u16::from_le_bytes([t[2 * i], t[2 * i + 1]]))
        }),
        wgpu::TextureFormat::Rgb10a2Unorm => {
            let v = u32::from_le_bytes([t[0], t[1], t[2], t[3]]);
            let c = |s: u32| ((v >> s) & 0x3FF) as f32 / 1023.0;
            [c(0), c(10), c(20), (v >> 30) as f32 / 3.0]
        }
        _ => std::array::from_fn(|i| f32::from(t[i]) / 255.0),
    }
}

/// log2 of the bytes per pixel of a resolve destination format; `None` if not resolvable yet.
fn dest_bpp_log2(format: u32) -> Option<u32> {
    match format {
        2 | 8 | 9 => Some(0),
        3 | 4 | 10 | 15 | 30 => Some(1),
        6 | 7 | 14 | 22 | 23 | 24 | 31 | 36 => Some(2),
        25 | 32 | 37 => Some(3),
        _ => None,
    }
}

/// Downsamples MSAA depth/stencil samples according to `RB_COPY_CONTROL` `copy_sample_select`.
fn downsample_depth(
    samples: &[(f32, u8)],
    w: u32,
    sx: u32,
    sy: u32,
    sample_sel: u32,
) -> Vec<(f32, u8)> {
    if sx * sy == 1 {
        return samples.to_vec();
    }
    let (w, sx, sy) = (w as usize, sx as usize, sy as usize);
    let h = samples.len() / w.max(1);
    let mut out = Vec::with_capacity(samples.len() / (sx * sy));
    for y in (0..h).step_by(sy) {
        for x in (0..w).step_by(sx) {
            let pick = |idx: usize| {
                let dx = idx % sx;
                let dy = (idx / sx).min(sy - 1);
                samples[(y + dy) * w + x + dx]
            };
            let s = match sample_sel {
                0..=3 => pick(sample_sel as usize),
                _ => {
                    let mut d = 0.0f32;
                    for j in 0..sy {
                        for i in 0..sx {
                            d += samples[(y + j) * w + x + i].0;
                        }
                    }
                    (d / (sx * sy) as f32, samples[y * w + x].1)
                }
            };
            out.push(s);
        }
    }
    out
}

/// Writes resolved depth/stencil samples into the tiled destination texture (`RB_COPY_DEST_*`).
fn write_depth_resolve(
    mem: &GuestMemory,
    regs: &[u32],
    r: [u32; 4],
    samples: &[(f32, u8)],
) -> bool {
    let info = regs[RB_COPY_DEST_INFO];
    let (endian, format, swap) = (info & 7, (info >> 7) & 0x3F, (info >> 24) & 1 != 0);
    let exp_bias = ((info >> 16) as i32) << 26 >> 26;
    let Some(bpp_log2) = dest_bpp_log2(format) else {
        return false;
    };
    let bpp = 1usize << bpp_log2;
    let pitch = (regs[RB_COPY_DEST_PITCH] & 0x3FFF).next_multiple_of(32);
    let base = regs[RB_COPY_DEST_BASE];
    let tile_log2 = 10 + bpp_log2;
    let phase = (base & 0xFFF) >> tile_log2;
    let dest_base = base - (phase << tile_log2);
    let (w, dx0) = (r[2] - r[0], r[0] + (phase << 5));
    let rows = (samples.len() as u32) / w.max(1);
    let mut offsets = Vec::with_capacity(samples.len());
    let (mut lo, mut hi) = (u32::MAX, 0);
    for y in r[1]..r[1] + rows {
        for x in dx0..dx0 + w {
            let o = texture::tiled_2d(x, y, pitch, bpp_log2);
            (lo, hi) = (lo.min(o), hi.max(o));
            offsets.push(o);
        }
    }
    if offsets.is_empty() {
        return true;
    }
    let (lo, hi) = (lo as usize, hi as usize);
    let va = mem.physical_to_virtual(dest_base + lo as u32);
    let mut buf = mem.read_bytes(va, hi + bpp - lo);
    let scale = 2f32.powi(exp_bias);
    let src_is_float = (regs[RB_DEPTH_INFO] >> 16) & 3 == 1;
    for (i, &(d, s)) in samples.iter().enumerate().take(offsets.len()) {
        let mut px = [0u8; 16];
        match format {
            22 => {
                let d24 = (d.clamp(0.0, 1.0) * 16_777_215.0).round() as u32;
                px[..4].copy_from_slice(&((d24 << 8) | u32::from(s)).to_le_bytes());
                swap_pixel(&mut px, endian, bpp);
            }
            23 => {
                let f24 = texture::f32_to_f24(d);
                px[..4].copy_from_slice(&((f24 << 8) | u32::from(s)).to_le_bytes());
                swap_pixel(&mut px, endian, bpp);
            }
            6 => {
                let d24 = if src_is_float {
                    texture::f32_to_f24(d)
                } else {
                    (d.clamp(0.0, 1.0) * 16_777_215.0).round() as u32
                };
                px[..4].copy_from_slice(&((d24 << 8) | u32::from(s)).to_le_bytes());
                swap_pixel(&mut px, endian, bpp);
            }
            36 => {
                px[..4].copy_from_slice(&(d * scale).to_le_bytes());
                swap_pixel(&mut px, endian, bpp);
            }
            _ => {
                px = dest_pixel(format, [d; 4], scale, swap, endian, bpp);
            }
        }
        let o = offsets[i] as usize - lo;
        buf[o..o + bpp].copy_from_slice(&px[..bpp]);
    }
    let _ = mem.write_bytes(va, &buf);
    true
}

fn f32_to_half(f: f32) -> u16 {
    let b = f.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xFF) as i32 - 127 + 15;
    let man = b & 0x7F_FFFF;
    if (b >> 23) & 0xFF == 0xFF {
        return sign | 0x7C00 | if man != 0 { 0x200 } else { 0 };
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
    sign | (exp as u16) << 10 | (man >> 13) as u16
}

/// One pixel in a guest color format, components from the low bits up.
fn encode_pixel(format: u32, c: [f32; 4]) -> [u8; 16] {
    let unorm =
        |v: f32, bits: u32| (v.clamp(0.0, 1.0) * ((1u32 << bits) - 1) as f32).round() as u32;
    let pack = |bits: [u32; 4]| {
        let mut v = 0u64;
        let mut shift = 0;
        for (i, n) in bits.into_iter().enumerate() {
            v |= u64::from(unorm(c[i], n)) << shift;
            shift += n;
        }
        v
    };
    let mut out = [0u8; 16];
    match format {
        2 | 8 | 9 => out[0] = unorm(c[0], 8) as u8,
        3 => out[..2].copy_from_slice(&(pack([5, 5, 5, 1]) as u16).to_le_bytes()),
        4 => out[..2].copy_from_slice(&(pack([5, 6, 5, 0]) as u16).to_le_bytes()),
        10 => out[..2].copy_from_slice(&(pack([8, 8, 0, 0]) as u16).to_le_bytes()),
        15 => out[..2].copy_from_slice(&(pack([4, 4, 4, 4]) as u16).to_le_bytes()),
        30 => out[..2].copy_from_slice(&f32_to_half(c[0]).to_le_bytes()),
        6 | 14 => out[..4].copy_from_slice(&(pack([8, 8, 8, 8]) as u32).to_le_bytes()),
        7 => out[..4].copy_from_slice(&(pack([10, 10, 10, 2]) as u32).to_le_bytes()),
        24 => out[..4].copy_from_slice(&(pack([16, 16, 0, 0]) as u32).to_le_bytes()),
        25 => out[..8].copy_from_slice(&pack([16, 16, 16, 16]).to_le_bytes()),
        31 | 32 => (0..4)
            .for_each(|i| out[2 * i..2 * i + 2].copy_from_slice(&f32_to_half(c[i]).to_le_bytes())),
        _ => (0..4).for_each(|i| out[4 * i..4 * i + 4].copy_from_slice(&c[i].to_le_bytes())),
    }
    out
}

/// Resolved pixels: linear floats, or RGBA8 bytes straight from a 1x render target.
enum Texels<'a> {
    Float(&'a [[f32; 4]]),
    Rgba8(&'a [u8]),
}

/// Byte-swaps one destination pixel of `bpp` bytes for `endian` (`xenos::Endian128`).
fn swap_pixel(px: &mut [u8; 16], endian: u32, bpp: usize) {
    match endian {
        1..=3 => texture::swap_endian(&mut px[..bpp], endian),
        4 => px[..bpp.max(8)]
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .for_each(|q| q.reverse()),
        5 => px.reverse(),
        _ => {}
    }
}

/// One resolved pixel in the destination format.
fn dest_pixel(
    format: u32,
    t: [f32; 4],
    scale: f32,
    swap: bool,
    endian: u32,
    bpp: usize,
) -> [u8; 16] {
    let mut c = t.map(|v| v * scale);
    if swap {
        c.swap(0, 2);
    }
    let mut px = encode_pixel(format, c);
    swap_pixel(&mut px, endian, bpp);
    px
}

/// Byte order of an RGBA8 sample written as k_8_8_8_8 with no exponent bias, for endian 0..=3.
fn order_8888(swap: bool, endian: u32) -> [usize; 4] {
    let c = if swap { [2, 1, 0, 3] } else { [0, 1, 2, 3] };
    let e = match endian {
        1 => [1, 0, 3, 2],
        2 => [3, 2, 1, 0],
        3 => [2, 3, 0, 1],
        _ => [0, 1, 2, 3],
    };
    e.map(|k| c[k])
}

/// Writes resolved texels into the tiled destination texture (`RB_COPY_DEST_*`).
/// Returns false for destination formats not handled yet.
fn write_resolve(mem: &GuestMemory, regs: &[u32], r: [u32; 4], texels: Texels) -> bool {
    let info = regs[RB_COPY_DEST_INFO];
    let (endian, format, swap) = (info & 7, (info >> 7) & 0x3F, (info >> 24) & 1 != 0);
    let exp_bias = ((info >> 16) as i32) << 26 >> 26;
    let Some(bpp_log2) = dest_bpp_log2(format) else {
        return false;
    };
    let bpp = 1usize << bpp_log2;
    let pitch = (regs[RB_COPY_DEST_PITCH] & 0x3FFF).next_multiple_of(32);
    let base = regs[RB_COPY_DEST_BASE];
    // D3D moves RB_COPY_DEST_BASE in 32x32 macro tiles; part of x can stay in the low bits.
    let tile_log2 = 10 + bpp_log2;
    let phase = (base & 0xFFF) >> tile_log2;
    let dest_base = base - (phase << tile_log2);
    let (w, dx0) = (r[2] - r[0], r[0] + (phase << 5));
    let n = match texels {
        Texels::Float(t) => t.len(),
        Texels::Rgba8(b) => b.len() / 4,
    } as u32;
    let rows = n / w.max(1);
    if let Texels::Rgba8(b) = texels
        && format == 6
        && exp_bias == 0
        && endian <= 3
        && dx0 + w <= pitch
        && rows > 0
    {
        // 32 rows of 32x32 macro tiles are one contiguous run of memory: write the bands in parallel.
        let band = (pitch as usize >> 5) << 12;
        let (b0, b1) = ((r[1] >> 5) as usize, ((r[1] + rows - 1) >> 5) as usize + 1);
        let va = mem.physical_to_virtual(dest_base + (b0 * band) as u32);
        let mut buf = mem.read_bytes(va, (b1 - b0) * band);
        let order = order_8888(swap, endian);
        let per = (b1 - b0).div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get()));
        std::thread::scope(|scope| {
            for (k, chunk) in buf.chunks_mut(per * band).enumerate() {
                scope.spawn(move || {
                    let first = ((b0 + k * per) * 32) as u32;
                    let start = (b0 + k * per) * band;
                    for y in first.max(r[1])..(first + per as u32 * 32).min(r[1] + rows) {
                        let src = &b[((y - r[1]) * w * 4) as usize..][..(w * 4) as usize];
                        for (x, s) in (dx0..dx0 + w).zip(src.as_chunks::<4>().0) {
                            let o = texture::tiled_2d(x, y, pitch, 2) as usize - start;
                            chunk[o..o + 4].copy_from_slice(&order.map(|k| s[k]));
                        }
                    }
                });
            }
        });
        let _ = mem.write_bytes(va, &buf);
        return true;
    }
    let mut offsets = Vec::with_capacity(n as usize);
    let (mut lo, mut hi) = (u32::MAX, 0);
    for y in r[1]..r[1] + rows {
        for x in dx0..dx0 + w {
            let o = texture::tiled_2d(x, y, pitch, bpp_log2);
            (lo, hi) = (lo.min(o), hi.max(o));
            offsets.push(o);
        }
    }
    if offsets.is_empty() {
        return true;
    }
    let (lo, hi) = (lo as usize, hi as usize);
    let va = mem.physical_to_virtual(dest_base + lo as u32);
    let mut buf = mem.read_bytes(va, hi + bpp - lo);
    let scale = 2f32.powi(exp_bias);
    for i in 0..offsets.len() as u32 {
        let px = match texels {
            Texels::Rgba8(b) => {
                let t = std::array::from_fn(|k| f32::from(b[4 * i as usize + k]) / 255.0);
                dest_pixel(format, t, scale, swap, endian, bpp)
            }
            Texels::Float(t) => dest_pixel(format, t[i as usize], scale, swap, endian, bpp),
        };
        let o = offsets[i as usize] as usize - lo;
        buf[o..o + bpp].copy_from_slice(&px[..bpp]);
    }
    let _ = mem.write_bytes(va, &buf);
    true
}

/// `(prim, vs hash, ps hash, RB_SURFACE_INFO, RB_COLOR_MASK)`.
pub type UnsupportedKey = (u32, u64, u64, u32, u32);

#[inline]
fn push_u32_le_slice(dst: &mut Vec<u8>, words: &[u32]) {
    #[cfg(target_endian = "little")]
    {
        // SAFETY: `words` is a valid initialized `[u32]` slice, and on little-endian hosts
        // its byte representation is already little-endian `u8` bytes.
        let bytes =
            unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), size_of_val(words)) };
        dst.extend_from_slice(bytes);
    }
    #[cfg(not(target_endian = "little"))]
    {
        dst.reserve(words.len() * 4);
        for &w in words {
            dst.extend_from_slice(&w.to_le_bytes());
        }
    }
}

fn words_to_bytes(w: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(w.len() * 4);
    push_u32_le_slice(&mut out, w);
    out
}

#[cfg(test)]
fn hash_bytes(b: &[u8]) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64 ^ b.len() as u64;
    let (chunks, rest) = b.as_chunks::<8>();
    for c in chunks {
        h = (h ^ u64::from_le_bytes(*c))
            .wrapping_mul(0x100_0000_01B3)
            .rotate_left(23);
    }
    for &x in rest {
        h = (h ^ u64::from(x)).wrapping_mul(0x100_0000_01B3);
    }
    h
}

pub(crate) fn hash_words(w: &[u32]) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64 ^ (w.len() * 4) as u64;
    let (pairs, rest) = w.as_chunks::<2>();
    for &[lo, hi] in pairs {
        let q = u64::from(lo) | u64::from(hi) << 32;
        h = (h ^ q).wrapping_mul(0x100_0000_01B3).rotate_left(23);
    }
    if let Some(&last) = rest.first() {
        for x in last.to_le_bytes() {
            h = (h ^ u64::from(x)).wrapping_mul(0x100_0000_01B3);
        }
    }
    h
}

const DEPTH_EXTRACT_WGSL: &str = r"struct DepthRect { origin: vec2<i32>, _pad: vec2<i32> }
@group(0) @binding(0) var d_tex: texture_depth_2d;
@group(0) @binding(1) var s_tex: texture_2d<u32>;
@group(0) @binding(2) var<uniform> rect: DepthRect;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
  let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
  return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec2<u32> {
  let coord = vec2<i32>(pos.xy) + rect.origin;
  let d = textureLoad(d_tex, coord, 0);
  let s = textureLoad(s_tex, coord, 0).x;
  return vec2<u32>(bitcast<u32>(d), s & 0xFFu);
}
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_fans_and_quads_become_triangle_lists() {
        assert_eq!(
            assemble(4, &[0, 1, 2, 3, 4, 5, 6], None),
            Some(vec![0, 1, 2, 3, 4, 5])
        );
        assert_eq!(
            assemble(6, &[0, 1, 2, 3, 4], None),
            Some(vec![0, 1, 2, 2, 1, 3, 2, 3, 4])
        );
        assert_eq!(
            assemble(5, &[0, 1, 2, 3], None),
            Some(vec![0, 1, 2, 0, 2, 3])
        );
        assert_eq!(
            assemble(13, &[0, 1, 2, 3], None),
            Some(vec![0, 1, 2, 0, 2, 3])
        );
        assert_eq!(assemble(1, &[0, 1], None), None);
    }

    #[test]
    fn a_strip_restarts_at_the_reset_index() {
        let r = 0xFFFF;
        assert_eq!(
            assemble(6, &[0, 1, 2, r, 5, 6, 7], Some(r)),
            Some(vec![0, 1, 2, 5, 6, 7])
        );
    }

    #[test]
    fn a_rectangle_adds_three_corners_that_point_at_its_first_triangle() {
        let v = assemble(8, &[7, 8, 9, 10, 11, 12], None).expect("rects draw");
        let corner = |k: u32, sel: u32| 0x8000_0000 | sel << 28 | k;
        assert_eq!(
            v,
            vec![
                7,
                8,
                9,
                corner(0, 0),
                corner(0, 1),
                corner(0, 2),
                10,
                11,
                12,
                corner(6, 0),
                corner(6, 1),
                corner(6, 2)
            ]
        );
    }

    fn regs() -> Vec<u32> {
        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[0x2000] = 1280; // RB_SURFACE_INFO: pitch
        r[0x2082] = 1280 | 720 << 16; // PA_SC_WINDOW_SCISSOR_BR
        r[0x200F] = 8192 | 8192 << 16; // PA_SC_SCREEN_SCISSOR_BR
        r[0x2302] = 1; // PA_SU_VTX_CNTL: OpenGL pixel centers, no half-pixel offset
        r
    }

    #[test]
    fn a_fullscreen_resolve_covers_the_whole_surface() {
        let r = regs();
        let verts = [0.0, 0.0, 1280.0, 0.0, 1280.0, 720.0];
        assert_eq!(resolve_rect(&r, Some(verts)), [0, 0, 1280, 720]);
    }

    #[test]
    fn a_resolve_rect_aligns_to_8_and_clamps_to_the_scissor() {
        let mut r = regs();
        r[0x2082] = 1280 | 700 << 16;
        let verts = [3.0, 9.0, 100.0, 9.0, 100.0, 710.0];
        assert_eq!(resolve_rect(&r, Some(verts)), [0, 8, 104, 704]);
    }

    #[test]
    fn screen_space_positions_map_to_host_pixels() {
        let mut r = regs();
        r[0x2206] = 0; // PA_CL_VTE_CNTL: no viewport scale/offset, positions are pixels
        let (s, o) = ndc_transform(&r, 1280, 2048);
        let x = 640.0 * s[0] + o[0];
        let y = 1024.0 * s[1] + o[1];
        assert!(
            (x - 0.0).abs() < 1e-6 && (y - 0.0).abs() < 1e-6,
            "center maps to NDC 0: {x} {y}"
        );
        assert!(((0.0 * s[1] + o[1]) - 1.0).abs() < 1e-6, "row 0 is NDC +1");
    }

    #[test]
    fn the_d3d_viewport_maps_clip_space_onto_its_rectangle() {
        let mut r = regs();
        r[0x2206] = 0x3F; // all six viewport scale/offset enables
        let f = |v: f32| v.to_bits();
        r[0x210F] = f(640.0); // XSCALE
        r[0x2110] = f(640.0); // XOFFSET
        r[0x2111] = f(-360.0); // YSCALE
        r[0x2112] = f(360.0); // YOFFSET
        r[0x2113] = f(1.0);
        r[0x2114] = f(0.0);
        let (s, o) = ndc_transform(&r, 1280, 2048);
        // Guest NDC (-1, 1) is pixel (0, 0); host NDC for pixel (0, 0) is (-1, 1).
        assert!(((-s[0] + o[0]) + 1.0).abs() < 1e-6);
        assert!(((1.0 * s[1] + o[1]) - 1.0).abs() < 1e-6);
        // Guest NDC (1, -1) is pixel (1280, 720): host y = 1 - 2 * 720 / 2048.
        assert!(((1.0 * s[0] + o[0]) - 1.0).abs() < 1e-6);
        assert!(((-s[1] + o[1]) - (1.0 - 1440.0 / 2048.0)).abs() < 1e-6);
    }

    /// The translator test encodings: `exece` of `count` instructions at slot 1.
    fn shader(count: u32, sequence: u32, instrs: &[[u32; 3]]) -> Vec<u32> {
        let mut dw = vec![1 | count << 12 | sequence << 16, 2 << 12, 0];
        instrs.iter().for_each(|i| dw.extend_from_slice(i));
        dw
    }

    fn mov(dest: u32, src: u32) -> [u32; 3] {
        [
            dest | 1 << 15 | 0b1111 << 16 | 50 << 26,
            0,
            src << 16 | src << 8 | 2 << 24 | 1 << 31 | 1 << 30,
        ]
    }

    /// `vfetch r<dest>, r0.x, vf0`, 32_32_32_32_FLOAT, `stride`/`offset` in dwords.
    fn vfetch(dest: u32, stride: u32, offset: u32) -> [u32; 3] {
        [
            dest << 12,
            0b011_010_001_000 | 38 << 16,
            stride | offset << 8,
        ]
    }

    #[test]
    fn a_triangle_draws_and_resolves_into_guest_memory() {
        let Some((mut gpu, mem, dest)) = draw_and_resolve(64, 16.0) else {
            return;
        };
        gpu.sync_resolves(&mem);
        assert_eq!(
            texel_at(&mem, dest, 4, 4),
            [255, 0, 0, 255],
            "inside the triangle"
        );
        assert_eq!(
            texel_at(&mem, dest, 20, 20),
            [0, 0, 0, 0],
            "outside the triangle, inside the resolve"
        );
    }

    #[test]
    fn a_4x_msaa_surface_shares_edram_with_a_1x_surface_of_twice_its_size() {
        // Pitch 32 at 4x MSAA is 64x(2 * rows) samples: the same EDRAM as the 1x pitch-64 surface.
        let Some((mut gpu, mem, dest)) = draw_and_resolve(32 | 2 << 16, 8.0) else {
            return;
        };
        gpu.sync_resolves(&mem);
        assert_eq!(
            texel_at(&mem, dest, 4, 4),
            [255, 0, 0, 255],
            "sample of pixel (2, 2)"
        );
        assert_eq!(
            texel_at(&mem, dest, 14, 0),
            [255, 0, 0, 255],
            "sample of pixel (7, 0)"
        );
        assert_eq!(texel_at(&mem, dest, 20, 20), [0, 0, 0, 0], "outside");
    }

    /// A tiled 2D k_8_8_8_8 fetch constant: `w` x `h` texels at `phys`, rows `pitch` texels apart.
    fn fetch_8888(phys: u32, w: u32, h: u32, pitch: u32, endian: u32, swizzle: u32) -> [u32; 6] {
        [
            1 << 31 | (pitch >> 5) << 22,
            phys | endian << 6 | 6,
            (w - 1) | (h - 1) << 13,
            swizzle << 1,
            0,
            1 << 9,
        ]
    }

    /// A fetch swizzle: the source of x, y, z, w (0-3 a channel, 4 zero, 5 one).
    const fn swz(x: u32, y: u32, z: u32, w: u32) -> u32 {
        x | y << 3 | z << 6 | w << 9
    }

    const IDENTITY: u32 = swz(0, 1, 2, 3);

    #[test]
    fn a_texture_whose_bytes_change_is_rewritten_in_place() {
        // Video planes change every frame. A new GPU texture per change stayed alive in cached
        // bind groups until the GPU ran out of memory in long songs.
        let Ok(mut gpu) = XenosRenderer::new() else {
            return;
        };
        let mem = GuestMemory::new().expect("guest memory");
        let tex = mem.alloc_physical(0x1000, 0x1000).expect("texture");
        let f = fetch_8888(
            GuestMemory::virtual_to_physical(tex),
            32,
            32,
            32,
            0,
            IDENTITY,
        );
        mem.write_be_u32(tex, 0x1122_3344);
        let before = gpu.texels(&mem, f).expect("decoded")[..4].to_vec();
        let id = gpu.textures[&f].target.id;
        mem.write_be_u32(tex, 0x5566_7788);
        let _ = gpu.take_frame(0); // a new frame: textures are hashed again
        let after = gpu.texels(&mem, f).expect("decoded")[..4].to_vec();
        assert_ne!(before, after, "the new bytes are sampled");
        assert_eq!(gpu.textures[&f].target.id, id, "in the same GPU texture");
    }

    #[test]
    fn the_gpu_swizzle_of_an_8888_resolve_matches_the_memory_path() {
        let s = [11u8, 22, 33, 44];
        for swap in [false, true] {
            for endian in 0..=3 {
                for fetch_endian in 0..=3 {
                    for sw in [IDENTITY, swz(2, 1, 0, 5), swz(4, 4, 4, 5), swz(3, 0, 1, 2)] {
                        let info = 6 << 7 | u32::from(swap) << 24 | endian;
                        let t =
                            TextureFetch::decode(fetch_8888(0x1000, 1, 1, 32, fetch_endian, sw));
                        let guest = order_8888(swap, endian).map(|k| s[k]);
                        let want = texture::to_rgba8(&guest, &t).expect("8888 decodes");
                        let got = resolve_swizzle(info, &t).map(|p| match p {
                            0..=3 => s[usize::from(p)],
                            4 => 0,
                            _ => 255,
                        });
                        assert_eq!(
                            got[..],
                            want[..],
                            "swap {swap} endian {endian} fetch endian {fetch_endian} swizzle {sw:o}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_resolve_is_sampled_on_the_gpu_and_reaches_guest_memory_only_when_synced() {
        let Some((mut gpu, mem, dest)) = draw_and_resolve(64, 16.0) else {
            return;
        };
        assert_eq!(
            texel_at(&mem, dest, 4, 4),
            [0, 0, 0, 0],
            "no readback at the resolve"
        );
        let f = fetch_8888(dest, 32, 32, 64, 0, IDENTITY);
        let texels = gpu.texels(&mem, f).expect("the resolved texture");
        assert_eq!(texels[(4 * 32 + 4) * 4..][..4], [255, 0, 0, 255]);
        gpu.sync_resolves(&mem);
        let want = texture::read_rgba8(&mem, &TextureFetch::decode(f)).expect("memory path");
        assert_eq!(texels, want, "same texels as the guest memory copy");
    }

    #[test]
    fn a_fetch_that_differs_from_a_pending_resolve_writes_it_to_guest_memory_first() {
        let Some((mut gpu, mem, dest)) = draw_and_resolve(64, 16.0) else {
            return;
        };
        let texels = gpu
            .texels(&mem, fetch_8888(dest, 16, 16, 64, 0, IDENTITY))
            .expect("decoded");
        assert_eq!(texels[(4 * 16 + 4) * 4..][..4], [255, 0, 0, 255]);
        assert_eq!(texel_at(&mem, dest, 4, 4), [255, 0, 0, 255]);
    }

    #[test]
    fn a_full_frame_resolve_is_kept_for_the_swap_of_its_destination() {
        let Some((mut gpu, _mem, dest)) = draw_and_resolve(64, 16.0) else {
            return;
        };
        assert!(
            gpu.take_frame(dest + 0x1000).is_none(),
            "another frontbuffer"
        );
        let (w, h, rgba) = gpu.take_frame(dest).expect("the resolved frame");
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba[(4 * 32 + 4) * 4..][..4], [255, 0, 0, 255]);
        assert_eq!(
            rgba[(20 * 32 + 20) * 4..][..4],
            [0, 0, 0, 255],
            "opaque for display"
        );
    }

    #[test]
    fn an_rgba8_resolve_over_several_tile_bands_lands_where_the_reference_encoder_puts_it() {
        let mem = GuestMemory::new().expect("guest memory");
        let dest = mem.alloc_physical(0x10_0000, 0x1000).expect("dest");
        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[RB_COPY_DEST_BASE] = GuestMemory::virtual_to_physical(dest);
        r[RB_COPY_DEST_PITCH] = 128 | 128 << 16;
        r[RB_COPY_DEST_INFO] = 6 << 7 | 1 << 24 | 2; // k_8_8_8_8, swap, 8in32
        let rect = [0, 8, 96, 80];
        let (w, h) = (96u32, 72u32);
        let bytes: Vec<u8> = (0..w * h * 4).map(|i| (i * 7 % 251) as u8).collect();
        assert!(write_resolve(&mem, &r, rect, Texels::Rgba8(&bytes)));
        for (i, s) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i as u32 % w, rect[1] + i as u32 / w);
            let want = dest_pixel(6, s.map(|v| f32::from(v) / 255.0), 1.0, true, 2, 4);
            let got = mem.read_bytes(dest + crate::texture::tiled_2d(x, y, 128, 2), 4);
            assert_eq!(got, want[..4], "pixel ({x}, {y})");
        }
    }

    #[test]
    fn the_8888_resolve_fast_path_gives_the_float_path_bytes() {
        for s in [[0u8, 0, 0, 0], [255, 128, 7, 200], [1, 2, 3, 4]] {
            for swap in [false, true] {
                for endian in 0..=3 {
                    let t = s.map(|v| f32::from(v) / 255.0);
                    assert_eq!(
                        order_8888(swap, endian).map(|k| s[k]),
                        dest_pixel(6, t, 1.0, swap, endian, 4)[..4],
                        "{s:?} swap {swap} endian {endian}"
                    );
                }
            }
        }
    }

    /// Draws a red triangle (0, 0) (s, 0) (0, s) in pixels on `surface` (`RB_SURFACE_INFO`), EDRAM
    /// base 0, then resolves 32x32 pixels of the 1x pitch-64 surface at base 0 to a tiled 8888
    /// texture. Returns the renderer, the guest memory and the texture's physical address; `None`
    /// without a GPU.
    fn draw_and_resolve(surface: u32, s: f32) -> Option<(XenosRenderer, GuestMemory, u32)> {
        let Ok(mut gpu) = XenosRenderer::new() else {
            eprintln!("no wgpu adapter: skipped");
            return None;
        };
        let mem = GuestMemory::new().expect("guest memory");
        let phys = |va: u32| GuestMemory::virtual_to_physical(va);
        // Vertex: position (pixels) then color.
        let vb = mem.alloc_physical(0x1000, 0x1000).expect("vb");
        let tri = [[0.0, 0.0], [s, 0.0], [0.0, s]];
        for (i, p) in tri.iter().enumerate() {
            let v = [p[0], p[1], 0.0, 1.0, 1.0, 0.0, 0.0, 1.0f32];
            for (j, f) in v.iter().enumerate() {
                mem.write_be_u32(vb + ((i * 8 + j) * 4) as u32, f.to_bits());
            }
        }
        let rect = mem.alloc_physical(0x1000, 0x1000).expect("rect");
        for (i, f) in [0.0f32, 0.0, 32.0, 0.0, 32.0, 32.0].iter().enumerate() {
            mem.write_be_u32(rect + (i * 4) as u32, f.to_bits());
        }
        let dest = mem.alloc_physical(0x1_0000, 0x1000).expect("dest");

        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[0x2000] = surface; // RB_SURFACE_INFO
        r[0x2001] = 0; // RB_COLOR_INFO: base 0, k_8_8_8_8
        r[0x2104] = 0xF; // RB_COLOR_MASK
        r[0x2201] = 1 | 1 << 16; // RB_BLENDCONTROL0: one/zero, add
        r[0x2082] = 64 | 64 << 16; // window scissor BR
        r[0x200F] = 8192 | 8192 << 16; // screen scissor BR
        r[0x2302] = 1; // OpenGL pixel centers
        r[0x2202] = 7; // RB_COLORCONTROL: alpha func always
        r[0x4800] = phys(vb) | 3; // vf0: vertex, address
        r[0x4801] = 2 | 24 << 2; // 8in32, 24 dwords
        let vs = shader(
            4,
            0b0101,
            &[vfetch(1, 8, 0), vfetch(2, 8, 4), mov(62, 1), mov(0, 2)],
        );
        let ps = shader(1, 0, &[mov(0, 0)]);

        r[0x2208] = 4; // RB_MODECONTROL: color + depth
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 4,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );

        r[0x2208] = 6; // copy
        r[0x2000] = 64; // RB_SURFACE_INFO: pitch 64, 1x
        r[0x4800] = phys(rect) | 3;
        r[0x4801] = 2 | 6 << 2;
        r[0x2318] = 1 << 20; // RB_COPY_CONTROL: convert from RT0
        r[0x2319] = phys(dest); // RB_COPY_DEST_BASE
        r[0x231A] = 64 | 64 << 16; // RB_COPY_DEST_PITCH
        r[0x231B] = 6 << 7; // RB_COPY_DEST_INFO: k_8_8_8_8, no swap, no endian
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );

        let dest_phys = phys(dest);
        Some((gpu, mem, dest_phys))
    }

    /// The 4 guest bytes of texel (x, y) of the pitch-64 tiled 8888 texture at `phys`.
    fn texel_at(mem: &GuestMemory, phys: u32, x: u32, y: u32) -> Vec<u8> {
        mem.read_bytes(
            mem.physical_to_virtual(phys) + crate::texture::tiled_2d(x, y, 64, 2),
            4,
        )
    }

    #[test]
    fn sliced_vertex_upload_draws_with_high_index_offset_from_large_buffer() {
        let Ok(mut gpu) = XenosRenderer::new() else {
            eprintln!("no wgpu adapter: skipped");
            return;
        };
        let mem = GuestMemory::new().expect("guest memory");
        let phys = |va: u32| GuestMemory::virtual_to_physical(va);
        // 2000-vertex buffer (64 KiB); only vertices 1000..=1002 are drawn via VGT_INDX_OFFSET.
        let vb = mem.alloc_physical(0x1_0000, 0x1000).expect("vb");
        let base_v = 1000usize;
        let tri = [[0.0f32, 0.0], [16.0, 0.0], [0.0, 16.0]];
        for (i, p) in tri.iter().enumerate() {
            let v = [p[0], p[1], 0.0, 1.0, 1.0, 0.0, 0.0, 1.0f32];
            for (j, f) in v.iter().enumerate() {
                mem.write_be_u32(vb + (((base_v + i) * 8 + j) * 4) as u32, f.to_bits());
            }
        }
        let rect = mem.alloc_physical(0x1000, 0x1000).expect("rect");
        for (i, f) in [0.0f32, 0.0, 32.0, 0.0, 32.0, 32.0].iter().enumerate() {
            mem.write_be_u32(rect + (i * 4) as u32, f.to_bits());
        }
        let dest = mem.alloc_physical(0x1_0000, 0x1000).expect("dest");

        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[0x2000] = 64;
        r[0x2001] = 0;
        r[0x2102] = base_v as u32; // VGT_INDX_OFFSET
        r[0x2104] = 0xF;
        r[0x2201] = 1 | 1 << 16;
        r[0x2082] = 64 | 64 << 16;
        r[0x200F] = 8192 | 8192 << 16;
        r[0x2302] = 1;
        r[0x2202] = 7;
        r[0x4800] = phys(vb) | 3;
        r[0x4801] = 2 | (2000 * 8) << 2; // 16,000 dwords = 64,000 bytes
        let vs = shader(
            4,
            0b0101,
            &[vfetch(1, 8, 0), vfetch(2, 8, 4), mov(62, 1), mov(0, 2)],
        );
        let ps = shader(1, 0, &[mov(0, 0)]);

        r[0x2208] = 4;
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 4,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );
        assert!(
            gpu.stats.vertex_bytes <= 128,
            "expected tight vertex slice <= 128 B, uploaded {} B",
            gpu.stats.vertex_bytes
        );

        r[0x2208] = 6;
        r[0x2102] = 0;
        r[0x4800] = phys(rect) | 3;
        r[0x4801] = 2 | 6 << 2;
        r[0x2318] = 1 << 20;
        r[0x2319] = phys(dest);
        r[0x231A] = 64 | 64 << 16;
        r[0x231B] = 6 << 7;
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );
        gpu.sync_resolves(&mem);
        assert_eq!(
            texel_at(&mem, phys(dest), 4, 4),
            [255, 0, 0, 255],
            "sliced triangle rendered"
        );
        assert_eq!(
            texel_at(&mem, phys(dest), 20, 20),
            [0, 0, 0, 0],
            "outside triangle"
        );
    }

    #[test]
    fn batched_draws_on_same_target_render_in_order_with_distinct_constants() {
        let Ok(mut gpu) = XenosRenderer::new() else {
            eprintln!("no wgpu adapter: skipped");
            return;
        };
        let mem = GuestMemory::new().expect("guest memory");
        let phys = |va: u32| GuestMemory::virtual_to_physical(va);
        let vb = mem.alloc_physical(0x1000, 0x1000).expect("vb");
        // Two overlapping triangles: big one covering (0..32, 0..32) and smaller one covering (0..16, 0..16).
        let verts = [
            [0.0f32, 0.0, 0.0, 1.0],
            [32.0, 0.0, 0.0, 1.0],
            [0.0, 32.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            [16.0, 0.0, 0.0, 1.0],
            [0.0, 16.0, 0.0, 1.0],
        ];
        for (i, v) in verts.iter().enumerate() {
            for (j, f) in v.iter().enumerate() {
                mem.write_be_u32(vb + ((i * 4 + j) * 4) as u32, f.to_bits());
            }
        }
        let rect = mem.alloc_physical(0x1000, 0x1000).expect("rect");
        for (i, f) in [0.0f32, 0.0, 32.0, 0.0, 32.0, 32.0].iter().enumerate() {
            mem.write_be_u32(rect + (i * 4) as u32, f.to_bits());
        }
        let dest = mem.alloc_physical(0x1_0000, 0x1000).expect("dest");

        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[0x2000] = 64;
        r[0x2001] = 0;
        r[0x2104] = 0xF;
        r[0x2201] = 1 | 1 << 16;
        r[0x2082] = 64 | 64 << 16;
        r[0x200F] = 8192 | 8192 << 16;
        r[0x2302] = 1;
        r[0x2202] = 7;
        r[0x4800] = phys(vb) | 3;
        r[0x4801] = 2 | 24 << 2;
        let vs = shader(2, 0b01, &[vfetch(1, 4, 0), mov(62, 1)]);
        // PS: `max oC0, c0, c0` (reads pixel shader constant c0 = register 0x4400..0x4403).
        let mov_c0 = [1 << 15 | 0b1111 << 16 | 50 << 26, 0, 2 << 24];
        let ps = shader(1, 0, &[mov_c0]);

        r[0x2208] = 4;
        // Draw 1: big red triangle at vertices 0..3 with PS c0 = (1, 0, 0, 1).
        r[0x4400] = 1.0f32.to_bits();
        r[0x4401] = 0.0f32.to_bits();
        r[0x4402] = 0.0f32.to_bits();
        r[0x4403] = 1.0f32.to_bits();
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 4,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );

        // Draw 2: smaller green triangle at vertices 3..6 with PS c0 = (0, 1, 0, 1), batched in the same pass.
        r[0x2102] = 3;
        r[0x4400] = 0.0f32.to_bits();
        r[0x4401] = 1.0f32.to_bits();
        r[0x4402] = 0.0f32.to_bits();
        r[0x4403] = 1.0f32.to_bits();
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 4,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );

        r[0x2208] = 6;
        r[0x2102] = 0;
        r[0x4800] = phys(rect) | 3;
        r[0x4801] = 2 | 6 << 2;
        r[0x2318] = 1 << 20;
        r[0x2319] = phys(dest);
        r[0x231A] = 64 | 64 << 16;
        r[0x231B] = 6 << 7;
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );
        gpu.sync_resolves(&mem);
        assert_eq!(
            texel_at(&mem, phys(dest), 4, 4),
            [0, 255, 0, 255],
            "second batched draw painted green on top"
        );
        assert_eq!(
            texel_at(&mem, phys(dest), 18, 2),
            [255, 0, 0, 255],
            "first batched draw kept red outside green"
        );
    }

    #[test]
    fn hash_words_matches_hash_bytes_for_even_and_odd_lengths() {
        for words in [
            &[][..],
            &[0x1234_5678],
            &[1, 2],
            &[0xDEAD_BEEF, 0xCAFE_BABE, 0x0102_0304],
        ] {
            assert_eq!(
                hash_words(words),
                hash_bytes(&words_to_bytes(words)),
                "len {}",
                words.len()
            );
        }
    }

    #[test]
    fn mode5_depth_clear_aliases_k8888_color_target_and_preserves_alpha_across_rgb_draws() {
        let Ok(mut gpu) = XenosRenderer::new() else {
            eprintln!("no wgpu adapter: skipped");
            return;
        };
        let mem = GuestMemory::new().expect("guest memory");
        let phys = |va: u32| GuestMemory::virtual_to_physical(va);

        // 4x MSAA clear rect covering 32x16 pixels = 64x32 samples, matching JD2015's D3D Clear.
        let write_clear_vb = |vb: u32, z: f32| {
            let pts = [
                [-0.5f32, -0.5, z, 1.0],
                [31.5, -0.5, z, 1.0],
                [31.5, 15.5, z, 1.0],
            ];
            for (i, v) in pts.iter().enumerate() {
                for (j, f) in v.iter().enumerate() {
                    mem.write_be_u32(vb + ((i * 4 + j) * 4) as u32, f.to_bits());
                }
            }
        };
        let clear_vb = mem.alloc_physical(0x1000, 0x1000).expect("clear_vb");
        write_clear_vb(clear_vb, 1.0); // d24 = 0xFFFFFF -> G=255, B=255, A=255

        // RGB-only triangle (mask = 7) writing red (1, 0, 0) with ps alpha = 0 over (0..16, 0..16).
        let tri_vb = mem.alloc_physical(0x1000, 0x1000).expect("tri_vb");
        for (i, p) in [[0.0f32, 0.0], [16.0, 0.0], [0.0, 16.0]].iter().enumerate() {
            let v = [p[0], p[1], 0.0, 1.0, 1.0, 0.0, 0.0, 0.0f32];
            for (j, f) in v.iter().enumerate() {
                mem.write_be_u32(tri_vb + ((i * 8 + j) * 4) as u32, f.to_bits());
            }
        }
        let rect = mem.alloc_physical(0x1000, 0x1000).expect("rect");
        for (i, f) in [0.0f32, 0.0, 32.0, 0.0, 32.0, 32.0].iter().enumerate() {
            mem.write_be_u32(rect + (i * 4) as u32, f.to_bits());
        }
        let dest = mem.alloc_physical(0x1_0000, 0x1000).expect("dest");

        let vs_clear = shader(2, 0b01, &[vfetch(1, 4, 0), mov(62, 1)]);
        let vs_tri = shader(
            4,
            0b0101,
            &[vfetch(1, 8, 0), vfetch(2, 8, 4), mov(62, 1), mov(0, 2)],
        );
        let ps_pass = shader(1, 0, &[mov(0, 0)]);

        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[RB_SURFACE_INFO] = 32 | (2 << 16); // pitch 32 @ 4x MSAA -> 64 host samples wide
        r[RB_COLOR_INFO[0]] = 0; // base 0, k_8_8_8_8
        r[RB_DEPTH_INFO] = 0; // base 0, kD24S8
        r[RB_STENCILREFMASK] = 0x00FF_00FF; // ref=0xFF, writemask=0xFF -> R=255
        r[RB_DEPTHCONTROL] = 0x0000_8777; // z_enable|z_write|zfunc=Always|stencil|stencilfunc=Always|zpass=Replace
        r[RB_COLOR_MASK] = 0xFFFF;
        r[RB_BLENDCONTROL0] = 1 | (1 << 16);
        r[PA_SC_WINDOW_SCISSOR_BR] = 64 | (64 << 16);
        r[PA_SC_SCREEN_SCISSOR_BR] = 8192 | (8192 << 16);
        r[PA_SU_VTX_CNTL] = 0; // D3D9 half-pixel +0.5
        r[RB_COLORCONTROL] = 7;
        r[FETCH_CONSTS] = phys(clear_vb) | 3;
        r[FETCH_CONSTS + 1] = 2 | (12 << 2);
        r[RB_MODECONTROL] = 5; // kDepthOnly
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs_clear,
            &ps_pass,
        );

        // Now draw RGB-only (mask = 7) at 1x MSAA pitch 64 into EDRAM base 0: Alpha must stay 255!
        r[RB_SURFACE_INFO] = 64;
        r[RB_COLOR_MASK] = 7;
        r[RB_DEPTHCONTROL] = 0;
        r[PA_SU_VTX_CNTL] = 1;
        r[FETCH_CONSTS] = phys(tri_vb) | 3;
        r[FETCH_CONSTS + 1] = 2 | (24 << 2);
        r[RB_MODECONTROL] = 4;
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 4,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs_tri,
            &ps_pass,
        );

        // Resolve 32x32 of EDRAM base 0 to tiled 8888 texture.
        r[RB_MODECONTROL] = 6;
        r[FETCH_CONSTS] = phys(rect) | 3;
        r[FETCH_CONSTS + 1] = 2 | (6 << 2);
        r[RB_COPY_CONTROL] = 1 << 20;
        r[RB_COPY_DEST_BASE] = phys(dest);
        r[RB_COPY_DEST_PITCH] = 64 | (64 << 16);
        r[RB_COPY_DEST_INFO] = 6 << 7;
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs_tri,
            &ps_pass,
        );
        gpu.sync_resolves(&mem);

        assert_eq!(
            texel_at(&mem, phys(dest), 4, 4),
            [255, 0, 0, 255],
            "RGB from mask-7 draw + Alpha=255 from mode-5 clear"
        );
        assert_eq!(
            texel_at(&mem, phys(dest), 20, 20),
            [255, 255, 255, 255],
            "uncovered area keeps white mode-5 clear"
        );

        // Second mode-5 clear: opaque black (R=0 via stencilref=0, G=0, B=0, A=255 via z = 0xFF0000 / 0xFFFFFF).
        write_clear_vb(clear_vb, (0x00FF_0000u32 as f32) / (0x00FF_FFFFu32 as f32));
        r[RB_SURFACE_INFO] = 32 | (2 << 16);
        r[RB_STENCILREFMASK] = 0x00FF_0000; // ref=0x00, writemask=0xFF -> R=0
        r[RB_DEPTHCONTROL] = 0x0000_8777;
        r[PA_SU_VTX_CNTL] = 0;
        r[FETCH_CONSTS] = phys(clear_vb) | 3;
        r[FETCH_CONSTS + 1] = 2 | (12 << 2);
        r[RB_MODECONTROL] = 5;
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs_clear,
            &ps_pass,
        );

        r[RB_SURFACE_INFO] = 64;
        r[RB_MODECONTROL] = 6;
        r[PA_SU_VTX_CNTL] = 1;
        r[FETCH_CONSTS] = phys(rect) | 3;
        r[FETCH_CONSTS + 1] = 2 | (6 << 2);
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs_tri,
            &ps_pass,
        );
        gpu.sync_resolves(&mem);

        assert_eq!(
            texel_at(&mem, phys(dest), 4, 4),
            [0, 0, 0, 255],
            "opaque black D24S8 clear writes RGBA=(0,0,0,255)"
        );
    }

    #[test]
    fn clamp_to_border_samples_the_border_color_outside_the_texture() {
        // JD2015's karaoke mask: sung glyphs sample inside a white 16x16 texture, unsung ones
        // past its edge get the border (ADR-034). Clamping to the edge colored whole lines.
        let Ok(mut gpu) = XenosRenderer::new() else {
            eprintln!("no wgpu adapter: skipped");
            return;
        };
        if !gpu
            .device
            .features()
            .contains(wgpu::Features::ADDRESS_MODE_CLAMP_TO_BORDER)
        {
            eprintln!("no clamp-to-border on this adapter: skipped");
            return;
        }
        let mem = GuestMemory::new().expect("guest memory");
        let phys = |va: u32| GuestMemory::virtual_to_physical(va);
        let tex = mem.alloc_physical(0x1000, 0x1000).expect("texture");
        mem.write_bytes(tex, &[255, 0, 0, 255].repeat(32 * 32))
            .unwrap();
        let rect = mem.alloc_physical(0x1000, 0x1000).expect("rect");
        for (i, f) in [0.0f32, 0.0, 32.0, 0.0, 32.0, 32.0].iter().enumerate() {
            mem.write_be_u32(rect + (i * 4) as u32, f.to_bits());
        }
        let dest = mem.alloc_physical(0x1_0000, 0x1000).expect("dest");
        let vb = mem.alloc_physical(0x1000, 0x1000).expect("vb");
        let vs = shader(
            4,
            0b0101,
            &[vfetch(1, 8, 0), vfetch(2, 8, 4), mov(62, 1), mov(0, 2)],
        );
        // tfetch2D r0, r0.xy, tf1; oC0 = r0.
        let tfetch = [1 | 1 << 20 | 0b01_00 << 26, 0b011_010_001_000, 1 << 14];
        let ps = shader(2, 0b0001, &[tfetch, mov(0, 0)]);

        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[RB_SURFACE_INFO] = 64;
        r[RB_COLOR_MASK] = 0xFFFF;
        r[RB_BLENDCONTROL0] = 1 | (1 << 16);
        r[PA_SC_WINDOW_SCISSOR_BR] = 64 | (64 << 16);
        r[PA_SC_SCREEN_SCISSOR_BR] = 8192 | (8192 << 16);
        r[PA_SU_VTX_CNTL] = 1;
        r[RB_COLORCONTROL] = 7;
        let mut tf1 = fetch_8888(phys(tex), 32, 32, 32, 0, IDENTITY);
        tf1[0] |= 6 << 10 | 2 << 13; // clamp x to border, y to edge
        tf1[5] |= 1; // border color: opaque white
        r[FETCH_CONSTS + 6..FETCH_CONSTS + 12].copy_from_slice(&tf1);

        // u = 0.5 inside the texture, u = 1.5 past its right edge.
        for (x0, u) in [(0.0f32, 0.5f32), (8.0, 1.5)] {
            let x1 = x0 + 8.0;
            for (i, v) in [[x0, 0.0], [x1, 0.0], [x1, 8.0]].iter().enumerate() {
                let words = [v[0], v[1], 0.0, 1.0, u, 0.5, 0.0, 0.0];
                for (j, f) in words.iter().enumerate() {
                    mem.write_be_u32(vb + ((i * 8 + j) * 4) as u32, f.to_bits());
                }
            }
            r[RB_MODECONTROL] = 4;
            r[FETCH_CONSTS] = phys(vb) | 3;
            r[FETCH_CONSTS + 1] = 2 | (24 << 2);
            let call = DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            };
            gpu.draw(&r, &mem, &call, &vs, &ps);
        }

        r[RB_MODECONTROL] = 6;
        r[FETCH_CONSTS] = phys(rect) | 3;
        r[FETCH_CONSTS + 1] = 2 | (6 << 2);
        r[RB_COPY_CONTROL] = 1 << 20;
        r[RB_COPY_DEST_BASE] = phys(dest);
        r[RB_COPY_DEST_PITCH] = 64 | (64 << 16);
        r[RB_COPY_DEST_INFO] = 6 << 7;
        let call = DrawCall {
            prim: 8,
            count: 3,
            index: IndexSource::Auto,
        };
        gpu.draw(&r, &mem, &call, &vs, &ps);
        gpu.sync_resolves(&mem);
        assert_eq!(texel_at(&mem, phys(dest), 4, 4), [255, 0, 0, 255], "inside");
        assert_eq!(
            texel_at(&mem, phys(dest), 12, 4),
            [255, 255, 255, 255],
            "past the edge: the border color"
        );
    }

    #[test]
    fn volume_3d_texture_uploads_and_samples_across_depth_slices() {
        let Ok(mut gpu) = XenosRenderer::new() else {
            eprintln!("no wgpu adapter: skipped");
            return;
        };
        let mem = GuestMemory::new().expect("guest memory");
        let phys = |va: u32| GuestMemory::virtual_to_physical(va);

        let colors: [[u8; 4]; 4] = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        // 4x4x4 tiled 3D k_8_8_8_8 texture: 32*32*4*4 = 16384 bytes.
        let tex_va = mem.alloc_physical(0x4000, 0x1000).expect("3d tex");
        let mut tex_bytes = vec![0u8; 32 * 32 * 4 * 4];
        for (z, c) in colors.iter().enumerate() {
            for y in 0..4u32 {
                for x in 0..4u32 {
                    let off = texture::tiled_3d(x, y, z as u32, 32, 32, 2) as usize;
                    tex_bytes[off..off + 4].copy_from_slice(c);
                }
            }
        }
        mem.write_bytes(tex_va, &tex_bytes).unwrap();

        let rect = mem.alloc_physical(0x1000, 0x1000).expect("rect");
        for (i, f) in [0.0f32, 0.0, 32.0, 0.0, 32.0, 32.0].iter().enumerate() {
            mem.write_be_u32(rect + (i * 4) as u32, f.to_bits());
        }
        let dest = mem.alloc_physical(0x1_0000, 0x1000).expect("dest");
        let vb = mem.alloc_physical(0x1000, 0x1000).expect("vb");

        // VS fetches pos (4 floats) + uvw (4 floats) -> oPos = r1, o0 = r2.
        let vs = shader(
            4,
            0b0101,
            &[vfetch(1, 8, 0), vfetch(2, 8, 4), mov(62, 1), mov(0, 2)],
        );
        // PS: tfetch3D r0, r0.xyz, tf1; oC0 = r0 (tf1 avoids colliding with vf0 at FETCH_CONSTS+0).
        let tfetch3d = [
            1 | (1 << 20) | (0b10_01_00 << 26),
            0b011_010_001_000,
            2 << 14,
        ];
        let ps_3d = shader(2, 0b0001, &[tfetch3d, mov(0, 0)]);

        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[RB_SURFACE_INFO] = 64;
        r[RB_COLOR_MASK] = 0xFFFF;
        r[RB_BLENDCONTROL0] = 1 | (1 << 16);
        r[PA_SC_WINDOW_SCISSOR_BR] = 64 | (64 << 16);
        r[PA_SC_SCREEN_SCISSOR_BR] = 8192 | (8192 << 16);
        r[PA_SU_VTX_CNTL] = 1;
        r[RB_COLORCONTROL] = 7;
        let tf1 = [
            (1 << 31) | (1 << 22), // tiled, pitch = 32
            phys(tex_va) | 6,      // endian=0, k_8_8_8_8
            3 | (3 << 11) | (3 << 22),
            IDENTITY << 1,
            0,
            2 << 9, // dimension = 3D
        ];
        r[FETCH_CONSTS + 6..FETCH_CONSTS + 12].copy_from_slice(&tf1);

        // Draw 4 strips (x = 0..8, 8..16, 16..24, 24..32), each sampling one Z slice.
        for (slice, &want) in colors.iter().enumerate() {
            let x0 = (slice * 8) as f32;
            let x1 = x0 + 8.0;
            let z = (slice as f32 + 0.5) / 4.0;
            let verts = [
                [x0, 0.0, 0.0, 1.0, 0.5, 0.5, z, 0.0],
                [x1, 0.0, 0.0, 1.0, 0.5, 0.5, z, 0.0],
                [x1, 8.0, 0.0, 1.0, 0.5, 0.5, z, 0.0],
            ];
            for (i, v) in verts.iter().enumerate() {
                for (j, f) in v.iter().enumerate() {
                    mem.write_be_u32(vb + ((i * 8 + j) * 4) as u32, f.to_bits());
                }
            }
            r[RB_MODECONTROL] = 4;
            r[FETCH_CONSTS] = phys(vb) | 3;
            r[FETCH_CONSTS + 1] = 2 | (24 << 2);
            gpu.draw(
                &r,
                &mem,
                &DrawCall {
                    prim: 8,
                    count: 3,
                    index: IndexSource::Auto,
                },
                &vs,
                &ps_3d,
            );
            let _ = want;
        }

        // Resolve and check every slice strip!
        r[RB_MODECONTROL] = 6;
        r[FETCH_CONSTS] = phys(rect) | 3;
        r[FETCH_CONSTS + 1] = 2 | (6 << 2);
        r[RB_COPY_CONTROL] = 1 << 20;
        r[RB_COPY_DEST_BASE] = phys(dest);
        r[RB_COPY_DEST_PITCH] = 64 | (64 << 16);
        r[RB_COPY_DEST_INFO] = 6 << 7;
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps_3d,
        );
        gpu.sync_resolves(&mem);
        assert!(
            gpu.stats.fallback_textures.is_empty(),
            "3D texture must not fall back: {:?}",
            gpu.stats.fallback_textures
        );
        for (slice, &want) in colors.iter().enumerate() {
            assert_eq!(
                texel_at(&mem, phys(dest), slice as u32 * 8 + 4, 4),
                want,
                "3D slice {slice}"
            );
        }
    }

    #[test]
    fn cube_texture_uploads_and_samples_all_six_faces() {
        let Ok(mut gpu) = XenosRenderer::new() else {
            eprintln!("no wgpu adapter: skipped");
            return;
        };
        let mem = GuestMemory::new().expect("guest memory");
        let phys = |va: u32| GuestMemory::virtual_to_physical(va);

        let face_colors: [[u8; 4]; 6] = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
            [0, 255, 255, 255],
            [255, 0, 255, 255],
        ];
        // 4x4x6 tiled cube k_8_8_8_8: each face is 32*32*4 = 4096 bytes -> 24576 bytes total.
        let tex_va = mem.alloc_physical(0x6000, 0x1000).expect("cube tex");
        let mut tex_bytes = vec![0u8; 6 * 4096];
        for (face, c) in face_colors.iter().enumerate() {
            for y in 0..4u32 {
                for x in 0..4u32 {
                    let off = face * 4096 + texture::tiled_2d(x, y, 32, 2) as usize;
                    tex_bytes[off..off + 4].copy_from_slice(c);
                }
            }
        }
        mem.write_bytes(tex_va, &tex_bytes).unwrap();

        let rect = mem.alloc_physical(0x1000, 0x1000).expect("rect");
        for (i, f) in [0.0f32, 0.0, 32.0, 0.0, 32.0, 32.0].iter().enumerate() {
            mem.write_be_u32(rect + (i * 4) as u32, f.to_bits());
        }
        let dest = mem.alloc_physical(0x1_0000, 0x1000).expect("dest");
        let vb = mem.alloc_physical(0x1000, 0x1000).expect("vb");

        let vs = shader(
            4,
            0b0101,
            &[vfetch(1, 8, 0), vfetch(2, 8, 4), mov(62, 1), mov(0, 2)],
        );
        // PS: tfetchCube r0, r0.xyz, tf1; oC0 = r0.
        let tfetch_cube = [
            1 | (1 << 20) | (0b10_01_00 << 26),
            0b011_010_001_000,
            3 << 14,
        ];
        let ps = shader(2, 0b0001, &[tfetch_cube, mov(0, 0)]);

        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[RB_SURFACE_INFO] = 64;
        r[RB_COLOR_MASK] = 0xFFFF;
        r[RB_BLENDCONTROL0] = 1 | (1 << 16);
        r[PA_SC_WINDOW_SCISSOR_BR] = 64 | (64 << 16);
        r[PA_SC_SCREEN_SCISSOR_BR] = 8192 | (8192 << 16);
        r[PA_SU_VTX_CNTL] = 1;
        r[RB_COLORCONTROL] = 7;
        let tf1 = [
            (1 << 31) | (1 << 22),
            phys(tex_va) | 6,
            3 | (3 << 13) | (5 << 26),
            IDENTITY << 1,
            0,
            3 << 9, // dimension = Cube
        ];
        r[FETCH_CONSTS + 6..FETCH_CONSTS + 12].copy_from_slice(&tf1);

        // Draw 6 strips passing Xenos `(1.5, 1.5, face_id)` (center of each cube face).
        for face in 0..6usize {
            let x0 = (face * 4) as f32;
            let x1 = x0 + 4.0;
            let f_id = face as f32;
            let verts = [
                [x0, 0.0, 0.0, 1.0, 1.5, 1.5, f_id, 0.0],
                [x1, 0.0, 0.0, 1.0, 1.5, 1.5, f_id, 0.0],
                [x1, 8.0, 0.0, 1.0, 1.5, 1.5, f_id, 0.0],
            ];
            for (i, v) in verts.iter().enumerate() {
                for (j, f) in v.iter().enumerate() {
                    mem.write_be_u32(vb + ((i * 8 + j) * 4) as u32, f.to_bits());
                }
            }
            r[RB_MODECONTROL] = 4;
            r[FETCH_CONSTS] = phys(vb) | 3;
            r[FETCH_CONSTS + 1] = 2 | (24 << 2);
            gpu.draw(
                &r,
                &mem,
                &DrawCall {
                    prim: 8,
                    count: 3,
                    index: IndexSource::Auto,
                },
                &vs,
                &ps,
            );
        }

        r[RB_MODECONTROL] = 6;
        r[FETCH_CONSTS] = phys(rect) | 3;
        r[FETCH_CONSTS + 1] = 2 | (6 << 2);
        r[RB_COPY_CONTROL] = 1 << 20;
        r[RB_COPY_DEST_BASE] = phys(dest);
        r[RB_COPY_DEST_PITCH] = 64 | (64 << 16);
        r[RB_COPY_DEST_INFO] = 6 << 7;
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );
        gpu.sync_resolves(&mem);
        assert!(
            gpu.stats.fallback_textures.is_empty(),
            "cube texture must not fall back: {:?}",
            gpu.stats.fallback_textures
        );
        for (face, &want) in face_colors.iter().enumerate() {
            assert_eq!(
                texel_at(&mem, phys(dest), face as u32 * 4 + 2, 4),
                want,
                "cube face {face}"
            );
        }
    }

    #[test]
    fn depth_resolve_writes_d24s8_and_d24fs8_to_guest_memory_and_clears() {
        let Ok(mut gpu) = XenosRenderer::new() else {
            eprintln!("no wgpu adapter: skipped");
            return;
        };
        let mem = GuestMemory::new().expect("guest memory");
        let phys = |va: u32| GuestMemory::virtual_to_physical(va);

        let vb = mem.alloc_physical(0x1000, 0x1000).expect("vb");
        for (i, p) in [[0.0f32, 0.0], [16.0, 0.0], [0.0, 16.0]].iter().enumerate() {
            let v = [p[0], p[1], 0.25, 1.0, 1.0, 0.0, 0.0, 1.0f32];
            for (j, f) in v.iter().enumerate() {
                mem.write_be_u32(vb + ((i * 8 + j) * 4) as u32, f.to_bits());
            }
        }
        let rect = mem.alloc_physical(0x1000, 0x1000).expect("rect");
        for (i, f) in [0.0f32, 0.0, 32.0, 0.0, 32.0, 32.0].iter().enumerate() {
            mem.write_be_u32(rect + (i * 4) as u32, f.to_bits());
        }
        let dest_unorm = mem.alloc_physical(0x1_0000, 0x1000).expect("dest_unorm");
        let dest_float = mem.alloc_physical(0x1_0000, 0x1000).expect("dest_float");

        let vs = shader(
            4,
            0b0101,
            &[vfetch(1, 8, 0), vfetch(2, 8, 4), mov(62, 1), mov(0, 2)],
        );
        let ps = shader(1, 0, &[mov(0, 0)]);

        let mut r = vec![0u32; crate::REGISTER_FILE_SIZE];
        r[RB_SURFACE_INFO] = 64;
        r[RB_COLOR_INFO[0]] = 0;
        r[RB_DEPTH_INFO] = 0x100; // distinct EDRAM base so color/depth don't collide
        r[RB_COLOR_MASK] = 0xFFFF;
        r[RB_BLENDCONTROL0] = 1 | (1 << 16);
        r[PA_SC_WINDOW_SCISSOR_BR] = 64 | (64 << 16);
        r[PA_SC_SCREEN_SCISSOR_BR] = 8192 | (8192 << 16);
        r[PA_SU_VTX_CNTL] = 1;
        r[RB_COLORCONTROL] = 7;

        // 1. Clear depth to 0.75 and stencil to 0x5A using clear-only copy command (kNull = 3).
        r[RB_MODECONTROL] = 6;
        r[FETCH_CONSTS] = phys(rect) | 3;
        r[FETCH_CONSTS + 1] = 2 | (6 << 2);
        r[RB_COPY_CONTROL] = 4 | (1 << 9) | (3 << 20);
        r[RB_DEPTH_CLEAR] = (0xC0_0000 << 8) | 0x5A;
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );

        // 2. Draw triangle at z = 0.25 with z_enable | z_write | zfunc = Less (1).
        r[RB_MODECONTROL] = 4;
        r[RB_DEPTHCONTROL] = 2 | 4 | (1 << 4);
        r[FETCH_CONSTS] = phys(vb) | 3;
        r[FETCH_CONSTS + 1] = 2 | (24 << 2);
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 4,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );

        // 3. Resolve depth (src = 4) to k_24_8 (format 22, endian = 2 = 8in32).
        r[RB_MODECONTROL] = 6;
        r[FETCH_CONSTS] = phys(rect) | 3;
        r[FETCH_CONSTS + 1] = 2 | (6 << 2);
        r[RB_COPY_CONTROL] = 4 | (1 << 20);
        r[RB_COPY_DEST_BASE] = phys(dest_unorm);
        r[RB_COPY_DEST_PITCH] = 64 | (64 << 16);
        r[RB_COPY_DEST_INFO] = 2 | (22 << 7);
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );

        let read_d24 = |dest_phys: u32, x: u32, y: u32| -> u32 {
            let off = texture::tiled_2d(x, y, 64, 2);
            mem.read_be_u32(mem.physical_to_virtual(dest_phys + off))
        };
        let cov = read_d24(phys(dest_unorm), 4, 4);
        let unc = read_d24(phys(dest_unorm), 24, 24);
        assert_eq!(cov & 0xFF, 0x5A, "covered stencil");
        assert_eq!(unc & 0xFF, 0x5A, "uncovered stencil");
        assert!(
            ((cov >> 8) as f32 / 16_777_215.0 - 0.25).abs() < 1e-4,
            "covered k_24_8 depth got {:#x}",
            cov >> 8
        );
        assert!(
            ((unc >> 8) as f32 / 16_777_215.0 - 0.75).abs() < 1e-4,
            "uncovered k_24_8 depth got {:#x}",
            unc >> 8
        );
        // 3b. Sample the resolved k_24_8 guest texture back through `texture_view` (RGBA32F or RGBA8).
        let f_d24 = [
            (1 << 31) | (2 << 22),
            phys(dest_unorm) | (2 << 6) | 22,
            31 | (31 << 13),
            IDENTITY << 1,
            0,
            1 << 9,
        ];
        let sampled = gpu.texels(&mem, f_d24).expect("k_24_8 samples cleanly");
        let px_idx = (4 * 32 + 4) as usize;
        if sampled.len() == 32 * 32 * 16 {
            let d = f32::from_le_bytes(sampled[px_idx * 16..][..4].try_into().unwrap());
            assert!((d - 0.25).abs() < 1e-4, "sampled Rgba32Float depth={d}");
        } else {
            let d = sampled[px_idx * 4];
            assert!((i32::from(d) - 64).abs() <= 1, "sampled Rgba8 depth={d}");
        }
        assert!(
            gpu.stats.fallback_textures.is_empty(),
            "k_24_8 texture must not fall back: {:?}",
            gpu.stats.fallback_textures
        );

        // 4. Resolve same depth surface to k_24_8_FLOAT (format 23, endian = 2) AND clear to 1.0/0xAA.
        r[RB_COPY_CONTROL] = 4 | (1 << 9) | (1 << 20);
        r[RB_DEPTH_CLEAR] = (0xFF_FFFF << 8) | 0xAA;
        r[RB_COPY_DEST_BASE] = phys(dest_float);
        r[RB_COPY_DEST_INFO] = 2 | (23 << 7);
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );
        let cov_f = read_d24(phys(dest_float), 4, 4);
        let unc_f = read_d24(phys(dest_float), 24, 24);
        assert_eq!(cov_f & 0xFF, 0x5A, "float resolve happens before clear");
        assert!(
            (texture::f24_to_f32(cov_f >> 8) - 0.25).abs() < 1e-4,
            "covered k_24_8_FLOAT depth got {:#x}",
            cov_f >> 8
        );
        assert!(
            (texture::f24_to_f32(unc_f >> 8) - 0.75).abs() < 1e-4,
            "uncovered k_24_8_FLOAT depth got {:#x}",
            unc_f >> 8
        );

        // 5. Resolve again to confirm the post-resolve depth clear took effect (depth=1.0, stencil=0xAA).
        r[RB_COPY_CONTROL] = 4 | (1 << 20);
        r[RB_COPY_DEST_BASE] = phys(dest_unorm);
        r[RB_COPY_DEST_INFO] = 2 | (22 << 7);
        gpu.draw(
            &r,
            &mem,
            &DrawCall {
                prim: 8,
                count: 3,
                index: IndexSource::Auto,
            },
            &vs,
            &ps,
        );
        let cleared = read_d24(phys(dest_unorm), 4, 4);
        assert_eq!(cleared & 0xFF, 0xAA, "cleared stencil");
        assert!(
            ((cleared >> 8) as f32 / 16_777_215.0 - 1.0).abs() < 1e-4,
            "cleared depth got {:#x}",
            cleared >> 8
        );
        assert!(
            !gpu.stats.skipped.contains_key("depth resolve"),
            "depth resolve must not be skipped: {:?}",
            gpu.stats.skipped
        );
    }

    #[test]
    fn texture_lru_evicts_stale_entries_when_over_budget() {
        let Ok(mut gpu) = XenosRenderer::new() else {
            return;
        };
        let dummy = make_texture(
            &gpu.device,
            4,
            4,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let stale_key = [1u32, 0, 0, 0, 0, 0];
        let fresh_key = [2u32, 0, 0, 0, 0, 0];
        gpu.textures.insert(
            stale_key,
            CachedTexture {
                hash: 11,
                epoch: 1,
                last_used: 0,
                bytes: MAX_CACHED_TEX_BYTES,
                target: dummy.clone(),
                source: 0,
            },
        );
        gpu.textures.insert(
            fresh_key,
            CachedTexture {
                hash: 22,
                epoch: 500,
                last_used: 490,
                bytes: 64 * 1024 * 1024,
                target: dummy,
                source: 0,
            },
        );
        gpu.cached_tex_bytes = MAX_CACHED_TEX_BYTES + 64 * 1024 * 1024;
        gpu.stats.swaps = 500;
        gpu.maybe_evict_textures();
        assert!(!gpu.textures.contains_key(&stale_key), "stale evicted");
        assert!(gpu.textures.contains_key(&fresh_key), "fresh kept");
        assert_eq!(gpu.cached_tex_bytes, 64 * 1024 * 1024);
    }
}
