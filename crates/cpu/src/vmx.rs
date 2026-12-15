use xenrust_ppc::{Instruction, Opcode};

use crate::context::CpuContext;
use crate::memory::GuestMemory;

/// Executes any AltiVec or Xenon VMX128 instruction against `ctx` and `mem`.
/// Returns `true` if `insn` was a vector instruction and was executed.
pub fn exec_vector(ctx: &mut CpuContext, mem: &GuestMemory, insn: Instruction) -> bool {
    let ea_indexed = |ctx: &CpuContext, insn: Instruction| -> u32 {
        let ra = insn.ra();
        let base = if ra == 0 { 0 } else { ctx.r[usize::from(ra)] };
        base.wrapping_add(ctx.r[usize::from(insn.rb())]) as u32
    };

    match insn.opcode {
        // --- VMX & VMX128 Memory ---
        Opcode::Lvx | Opcode::Lvxl => {
            let ea = ea_indexed(ctx, insn) & !0xF;
            ctx.vr[usize::from(insn.rt())] = mem.read_be_u128_lanes(ea);
        }
        Opcode::Lvx128 | Opcode::Lvxl128 => {
            let ea = ea_indexed(ctx, insn) & !0xF;
            ctx.vr[usize::from(insn.vd128())] = mem.read_be_u128_lanes(ea);
        }
        Opcode::Stvx | Opcode::Stvxl => {
            let ea = ea_indexed(ctx, insn) & !0xF;
            mem.write_be_u128_lanes(ea, ctx.vr[usize::from(insn.rt())]);
        }
        Opcode::Stvx128 | Opcode::Stvxl128 => {
            let ea = ea_indexed(ctx, insn) & !0xF;
            mem.write_be_u128_lanes(ea, ctx.vr[usize::from(insn.vd128())]);
        }
        Opcode::Lvebx => {
            let ea = ea_indexed(ctx, insn);
            let mut b = [0u8; 16];
            let lane = (ea & 0xF) as usize;
            b[lane] = mem.read_u8(ea);
            ctx.set_vr_bytes(insn.rt(), b);
        }
        Opcode::Lvehx => {
            let ea = ea_indexed(ctx, insn) & !1;
            let mut b = [0u8; 16];
            let off = (ea & 0xE) as usize;
            let v = mem.read_be_u16(ea).to_be_bytes();
            b[off] = v[0];
            b[off + 1] = v[1];
            ctx.set_vr_bytes(insn.rt(), b);
        }
        Opcode::Lvewx | Opcode::Lvewx128 => {
            let ea = ea_indexed(ctx, insn) & !3;
            let dst = if insn.opcode == Opcode::Lvewx128 {
                insn.vd128()
            } else {
                insn.rt()
            };
            let mut w = [0u32; 4];
            w[((ea >> 2) & 3) as usize] = mem.read_be_u32(ea);
            ctx.vr[usize::from(dst)] = w;
        }
        Opcode::Stvebx => {
            let ea = ea_indexed(ctx, insn);
            let b = ctx.vr_bytes(insn.rt());
            mem.write_u8(ea, b[(ea & 0xF) as usize]);
        }
        Opcode::Stvehx => {
            let ea = ea_indexed(ctx, insn) & !1;
            let b = ctx.vr_bytes(insn.rt());
            let off = (ea & 0xE) as usize;
            mem.write_be_u16(ea, u16::from_be_bytes([b[off], b[off + 1]]));
        }
        Opcode::Stvewx | Opcode::Stvewx128 => {
            let ea = ea_indexed(ctx, insn) & !3;
            let src = if insn.opcode == Opcode::Stvewx128 {
                insn.vd128()
            } else {
                insn.rt()
            };
            let w = ctx.vr[usize::from(src)][((ea >> 2) & 3) as usize];
            mem.write_be_u32(ea, w);
        }
        Opcode::Lvsl | Opcode::Lvsl128 => {
            let ea = ea_indexed(ctx, insn);
            let sh = (ea & 0xF) as u8;
            let mut b = [0u8; 16];
            for (i, slot) in b.iter_mut().enumerate() {
                *slot = sh + i as u8;
            }
            let dst = if insn.opcode == Opcode::Lvsl128 {
                insn.vd128()
            } else {
                insn.rt()
            };
            ctx.set_vr_bytes(dst, b);
        }
        Opcode::Lvsr | Opcode::Lvsr128 => {
            let ea = ea_indexed(ctx, insn);
            let sh = (0x10u8).wrapping_sub((ea & 0xF) as u8);
            let mut b = [0u8; 16];
            for (i, slot) in b.iter_mut().enumerate() {
                *slot = sh + i as u8;
            }
            let dst = if insn.opcode == Opcode::Lvsr128 {
                insn.vd128()
            } else {
                insn.rt()
            };
            ctx.set_vr_bytes(dst, b);
        }
        Opcode::Lvlx | Opcode::Lvlxl | Opcode::Lvlx128 | Opcode::Lvlxl128 => {
            let ea = ea_indexed(ctx, insn);
            let eb = (ea & 0xF) as usize;
            let mut b = [0u8; 16];
            for (i, slot) in b.iter_mut().enumerate().take(16 - eb) {
                *slot = mem.read_u8(ea.wrapping_add(i as u32));
            }
            let dst = if matches!(insn.opcode, Opcode::Lvlx128 | Opcode::Lvlxl128) {
                insn.vd128()
            } else {
                insn.rt()
            };
            ctx.set_vr_bytes(dst, b);
        }
        Opcode::Lvrx | Opcode::Lvrxl | Opcode::Lvrx128 | Opcode::Lvrxl128 => {
            let ea = ea_indexed(ctx, insn);
            let eb = (ea & 0xF) as usize;
            let mut b = [0u8; 16];
            if eb != 0 {
                let aligned = ea & !0xF;
                for i in 0..eb {
                    b[16 - eb + i] = mem.read_u8(aligned.wrapping_add(i as u32));
                }
            }
            let dst = if matches!(insn.opcode, Opcode::Lvrx128 | Opcode::Lvrxl128) {
                insn.vd128()
            } else {
                insn.rt()
            };
            ctx.set_vr_bytes(dst, b);
        }
        Opcode::Stvlx | Opcode::Stvlxl | Opcode::Stvlx128 | Opcode::Stvlxl128 => {
            let ea = ea_indexed(ctx, insn);
            let eb = (ea & 0xF) as usize;
            let src = if matches!(insn.opcode, Opcode::Stvlx128 | Opcode::Stvlxl128) {
                insn.vd128()
            } else {
                insn.rt()
            };
            let b = ctx.vr_bytes(src);
            for (i, &byte) in b.iter().enumerate().take(16 - eb) {
                mem.write_u8(ea.wrapping_add(i as u32), byte);
            }
        }
        Opcode::Stvrx | Opcode::Stvrxl | Opcode::Stvrx128 | Opcode::Stvrxl128 => {
            let ea = ea_indexed(ctx, insn);
            let eb = (ea & 0xF) as usize;
            if eb != 0 {
                let src = if matches!(insn.opcode, Opcode::Stvrx128 | Opcode::Stvrxl128) {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                let b = ctx.vr_bytes(src);
                let aligned = ea & !0xF;
                for i in 0..eb {
                    mem.write_u8(aligned.wrapping_add(i as u32), b[16 - eb + i]);
                }
            }
        }

        // --- Floating-point vector arithmetic (AltiVec + VMX128) ---
        Opcode::Vaddfp | Opcode::Vaddfp128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr_f32(a);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(
                d,
                [va[0] + vb[0], va[1] + vb[1], va[2] + vb[2], va[3] + vb[3]],
            );
        }
        Opcode::Vsubfp | Opcode::Vsubfp128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr_f32(a);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(
                d,
                [va[0] - vb[0], va[1] - vb[1], va[2] - vb[2], va[3] - vb[3]],
            );
        }
        Opcode::Vmulfp128 => {
            let va = ctx.vr_f32(insn.va128());
            let vb = ctx.vr_f32(insn.vb128());
            ctx.set_vr_f32(
                insn.vd128(),
                [va[0] * vb[0], va[1] * vb[1], va[2] * vb[2], va[3] * vb[3]],
            );
        }
        Opcode::Vmaddfp => {
            let va = ctx.vr_f32(insn.ra());
            let vb = ctx.vr_f32(insn.rb());
            let vc = ctx.vr_f32(insn.fc());
            ctx.set_vr_f32(
                insn.rt(),
                [
                    va[0] * vc[0] + vb[0],
                    va[1] * vc[1] + vb[1],
                    va[2] * vc[2] + vb[2],
                    va[3] * vc[3] + vb[3],
                ],
            );
        }
        Opcode::Vmaddfp128 => {
            // VD = VA * VB + VD
            let d = insn.vd128();
            let va = ctx.vr_f32(insn.va128());
            let vb = ctx.vr_f32(insn.vb128());
            let vd = ctx.vr_f32(d);
            ctx.set_vr_f32(
                d,
                [
                    va[0] * vb[0] + vd[0],
                    va[1] * vb[1] + vd[1],
                    va[2] * vb[2] + vd[2],
                    va[3] * vb[3] + vd[3],
                ],
            );
        }
        Opcode::Vmaddcfp128 => {
            // VD = VA * VD + VB
            let d = insn.vd128();
            let va = ctx.vr_f32(insn.va128());
            let vb = ctx.vr_f32(insn.vb128());
            let vd = ctx.vr_f32(d);
            ctx.set_vr_f32(
                d,
                [
                    va[0] * vd[0] + vb[0],
                    va[1] * vd[1] + vb[1],
                    va[2] * vd[2] + vb[2],
                    va[3] * vd[3] + vb[3],
                ],
            );
        }
        Opcode::Vnmsubfp => {
            let va = ctx.vr_f32(insn.ra());
            let vb = ctx.vr_f32(insn.rb());
            let vc = ctx.vr_f32(insn.fc());
            ctx.set_vr_f32(
                insn.rt(),
                [
                    -(va[0] * vc[0] - vb[0]),
                    -(va[1] * vc[1] - vb[1]),
                    -(va[2] * vc[2] - vb[2]),
                    -(va[3] * vc[3] - vb[3]),
                ],
            );
        }
        Opcode::Vnmsubfp128 => {
            // VD = -(VA * VB - VD), like vmaddfp128: there is no room for a fourth register.
            let d = insn.vd128();
            let va = ctx.vr_f32(insn.va128());
            let vb = ctx.vr_f32(insn.vb128());
            let vd = ctx.vr_f32(d);
            ctx.set_vr_f32(
                d,
                [
                    -(va[0] * vb[0] - vd[0]),
                    -(va[1] * vb[1] - vd[1]),
                    -(va[2] * vb[2] - vd[2]),
                    -(va[3] * vb[3] - vd[3]),
                ],
            );
        }
        Opcode::Vmsum3fp128 => {
            let va = ctx.vr_f32(insn.va128());
            let vb = ctx.vr_f32(insn.vb128());
            let s = va[0] * vb[0] + va[1] * vb[1] + va[2] * vb[2];
            ctx.set_vr_f32(insn.vd128(), [s, s, s, s]);
        }
        Opcode::Vmsum4fp128 => {
            let va = ctx.vr_f32(insn.va128());
            let vb = ctx.vr_f32(insn.vb128());
            let s = va[0] * vb[0] + va[1] * vb[1] + va[2] * vb[2] + va[3] * vb[3];
            ctx.set_vr_f32(insn.vd128(), [s, s, s, s]);
        }
        Opcode::Vmaxfp | Opcode::Vmaxfp128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr_f32(a);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(
                d,
                [
                    va[0].max(vb[0]),
                    va[1].max(vb[1]),
                    va[2].max(vb[2]),
                    va[3].max(vb[3]),
                ],
            );
        }
        Opcode::Vminfp | Opcode::Vminfp128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr_f32(a);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(
                d,
                [
                    va[0].min(vb[0]),
                    va[1].min(vb[1]),
                    va[2].min(vb[2]),
                    va[3].min(vb[3]),
                ],
            );
        }
        Opcode::Vrefp | Opcode::Vrefp128 => {
            let (d, b) = v_db(insn);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(d, [1.0 / vb[0], 1.0 / vb[1], 1.0 / vb[2], 1.0 / vb[3]]);
        }
        Opcode::Vrsqrtefp | Opcode::Vrsqrtefp128 => {
            let (d, b) = v_db(insn);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(
                d,
                [
                    1.0 / vb[0].sqrt(),
                    1.0 / vb[1].sqrt(),
                    1.0 / vb[2].sqrt(),
                    1.0 / vb[3].sqrt(),
                ],
            );
        }
        Opcode::Vexptefp | Opcode::Vexptefp128 => {
            let (d, b) = v_db(insn);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(d, [vb[0].exp2(), vb[1].exp2(), vb[2].exp2(), vb[3].exp2()]);
        }
        Opcode::Vlogefp | Opcode::Vlogefp128 => {
            let (d, b) = v_db(insn);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(d, [vb[0].log2(), vb[1].log2(), vb[2].log2(), vb[3].log2()]);
        }
        Opcode::Vrfin | Opcode::Vrfin128 => {
            let (d, b) = v_db(insn);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(
                d,
                [
                    vb[0].round_ties_even(),
                    vb[1].round_ties_even(),
                    vb[2].round_ties_even(),
                    vb[3].round_ties_even(),
                ],
            );
        }
        Opcode::Vrfiz | Opcode::Vrfiz128 => {
            let (d, b) = v_db(insn);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(
                d,
                [vb[0].trunc(), vb[1].trunc(), vb[2].trunc(), vb[3].trunc()],
            );
        }
        Opcode::Vrfip | Opcode::Vrfip128 => {
            let (d, b) = v_db(insn);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(d, [vb[0].ceil(), vb[1].ceil(), vb[2].ceil(), vb[3].ceil()]);
        }
        Opcode::Vrfim | Opcode::Vrfim128 => {
            let (d, b) = v_db(insn);
            let vb = ctx.vr_f32(b);
            ctx.set_vr_f32(
                d,
                [vb[0].floor(), vb[1].floor(), vb[2].floor(), vb[3].floor()],
            );
        }
        Opcode::Vcfsx | Opcode::Vcsxwfp128 => {
            let (d, b) = v_db(insn);
            let scale = 2.0f32.powi(-(insn.ra() as i32));
            let w = ctx.vr[usize::from(b)];
            ctx.set_vr_f32(
                d,
                [
                    (w[0] as i32 as f32) * scale,
                    (w[1] as i32 as f32) * scale,
                    (w[2] as i32 as f32) * scale,
                    (w[3] as i32 as f32) * scale,
                ],
            );
        }
        Opcode::Vcfux | Opcode::Vcuxwfp128 => {
            let (d, b) = v_db(insn);
            let scale = 2.0f32.powi(-(insn.ra() as i32));
            let w = ctx.vr[usize::from(b)];
            ctx.set_vr_f32(
                d,
                [
                    (w[0] as f32) * scale,
                    (w[1] as f32) * scale,
                    (w[2] as f32) * scale,
                    (w[3] as f32) * scale,
                ],
            );
        }
        Opcode::Vctsxs | Opcode::Vcfpsxws128 => {
            let (d, b) = v_db(insn);
            let scale = 2.0f32.powi(insn.ra() as i32);
            let vb = ctx.vr_f32(b);
            let cvt = |x: f32| -> u32 {
                if x.is_nan() {
                    0
                } else {
                    (x * scale).clamp(i32::MIN as f32, i32::MAX as f32) as i32 as u32
                }
            };
            ctx.vr[usize::from(d)] = [cvt(vb[0]), cvt(vb[1]), cvt(vb[2]), cvt(vb[3])];
        }
        Opcode::Vctuxs | Opcode::Vcfpuxws128 => {
            let (d, b) = v_db(insn);
            let scale = 2.0f32.powi(insn.ra() as i32);
            let vb = ctx.vr_f32(b);
            let cvt = |x: f32| -> u32 {
                if x.is_nan() || x <= 0.0 {
                    0
                } else {
                    (x * scale).clamp(0.0, u32::MAX as f32) as u32
                }
            };
            ctx.vr[usize::from(d)] = [cvt(vb[0]), cvt(vb[1]), cvt(vb[2]), cvt(vb[3])];
        }

        // --- Bitwise & select ---
        Opcode::Vand | Opcode::Vand128 => {
            let (d, a, b) = v_dab(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            ctx.vr[usize::from(d)] = [va[0] & vb[0], va[1] & vb[1], va[2] & vb[2], va[3] & vb[3]];
        }
        Opcode::Vandc | Opcode::Vandc128 => {
            let (d, a, b) = v_dab(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            ctx.vr[usize::from(d)] = [
                va[0] & !vb[0],
                va[1] & !vb[1],
                va[2] & !vb[2],
                va[3] & !vb[3],
            ];
        }
        Opcode::Vor | Opcode::Vor128 => {
            let (d, a, b) = v_dab(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            ctx.vr[usize::from(d)] = [va[0] | vb[0], va[1] | vb[1], va[2] | vb[2], va[3] | vb[3]];
        }
        Opcode::Vxor | Opcode::Vxor128 => {
            let (d, a, b) = v_dab(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            ctx.vr[usize::from(d)] = [va[0] ^ vb[0], va[1] ^ vb[1], va[2] ^ vb[2], va[3] ^ vb[3]];
        }
        Opcode::Vnor | Opcode::Vnor128 => {
            let (d, a, b) = v_dab(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            ctx.vr[usize::from(d)] = [
                !(va[0] | vb[0]),
                !(va[1] | vb[1]),
                !(va[2] | vb[2]),
                !(va[3] | vb[3]),
            ];
        }
        Opcode::Vsel => {
            let va = ctx.vr[usize::from(insn.ra())];
            let vb = ctx.vr[usize::from(insn.rb())];
            let vc = ctx.vr[usize::from(insn.fc())];
            ctx.vr[usize::from(insn.rt())] = [
                (va[0] & !vc[0]) | (vb[0] & vc[0]),
                (va[1] & !vc[1]) | (vb[1] & vc[1]),
                (va[2] & !vc[2]) | (vb[2] & vc[2]),
                (va[3] & !vc[3]) | (vb[3] & vc[3]),
            ];
        }
        Opcode::Vsel128 => {
            // VD = (VA & ~VD) | (VB & VD)
            let d = insn.vd128();
            let va = ctx.vr[usize::from(insn.va128())];
            let vb = ctx.vr[usize::from(insn.vb128())];
            let vc = ctx.vr[usize::from(d)];
            ctx.vr[usize::from(d)] = [
                (va[0] & !vc[0]) | (vb[0] & vc[0]),
                (va[1] & !vc[1]) | (vb[1] & vc[1]),
                (va[2] & !vc[2]) | (vb[2] & vc[2]),
                (va[3] & !vc[3]) | (vb[3] & vc[3]),
            ];
        }

        // --- Permutes, splats, merges, rotates, shifts ---
        Opcode::Vperm | Opcode::Vperm128 => {
            let (d, a, b, c) = if insn.opcode == Opcode::Vperm128 {
                (insn.vd128(), insn.va128(), insn.vb128(), insn.vc128())
            } else {
                (insn.rt(), insn.ra(), insn.rb(), insn.fc())
            };
            let ba = ctx.vr_bytes(a);
            let bb = ctx.vr_bytes(b);
            let bc = ctx.vr_bytes(c);
            let mut out = [0u8; 16];
            for i in 0..16 {
                let sel = (bc[i] & 0x1F) as usize;
                out[i] = if sel < 16 { ba[sel] } else { bb[sel - 16] };
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vpermwi128 => {
            let perm = insn.vperm_imm();
            let vb = ctx.vr[usize::from(insn.vb128())];
            ctx.vr[usize::from(insn.vd128())] = [
                vb[((perm >> 6) & 3) as usize],
                vb[((perm >> 4) & 3) as usize],
                vb[((perm >> 2) & 3) as usize],
                vb[(perm & 3) as usize],
            ];
        }
        Opcode::Vsldoi | Opcode::Vsldoi128 => {
            let (d, a, b, sh) = if insn.opcode == Opcode::Vsldoi128 {
                (
                    insn.vd128(),
                    insn.va128(),
                    insn.vb128(),
                    usize::from(insn.vsldoi128_sh()),
                )
            } else {
                (
                    insn.rt(),
                    insn.ra(),
                    insn.rb(),
                    usize::from(insn.fc() & 0xF),
                )
            };
            let ba = ctx.vr_bytes(a);
            let bb = ctx.vr_bytes(b);
            let mut out = [0u8; 16];
            for (i, slot) in out.iter_mut().enumerate() {
                let idx = i + sh;
                *slot = if idx < 16 { ba[idx] } else { bb[idx - 16] };
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vrlimi128 => {
            let d = insn.vd128();
            let mask = insn.ra(); // bit3=X, bit2=Y, bit1=Z, bit0=W
            let rot = usize::from(insn.vx128_z());
            let vb = ctx.vr[usize::from(insn.vb128())];
            let mut vd = ctx.vr[usize::from(d)];
            for i in 0..4 {
                if ((mask >> (3 - i)) & 1) != 0 {
                    vd[i] = vb[(i + rot) & 3];
                }
            }
            ctx.vr[usize::from(d)] = vd;
        }
        Opcode::Vspltb => {
            let b = ctx.vr_bytes(insn.rb());
            let v = b[usize::from(insn.ra() & 0xF)];
            ctx.set_vr_bytes(insn.rt(), [v; 16]);
        }
        Opcode::Vsplth => {
            let b = ctx.vr_bytes(insn.rb());
            let idx = usize::from(insn.ra() & 7) * 2;
            let mut out = [0u8; 16];
            for i in 0..8 {
                out[i * 2] = b[idx];
                out[i * 2 + 1] = b[idx + 1];
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vspltw | Opcode::Vspltw128 => {
            let (d, b) = v_db(insn);
            let lane = ctx.vr[usize::from(b)][usize::from(insn.ra() & 3)];
            ctx.vr[usize::from(d)] = [lane; 4];
        }
        Opcode::Vspltisb => {
            let v = insn.simm5() as i8 as u8;
            ctx.set_vr_bytes(insn.rt(), [v; 16]);
        }
        Opcode::Vspltish => {
            let v = (insn.simm5() as i16).to_be_bytes();
            let mut out = [0u8; 16];
            for i in 0..8 {
                out[i * 2] = v[0];
                out[i * 2 + 1] = v[1];
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vspltisw | Opcode::Vspltisw128 => {
            let d = if insn.opcode == Opcode::Vspltisw128 {
                insn.vd128()
            } else {
                insn.rt()
            };
            let v = insn.simm5() as u32;
            ctx.vr[usize::from(d)] = [v; 4];
        }
        Opcode::Vmrghw | Opcode::Vmrghw128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr[usize::from(a)];
            let vb = ctx.vr[usize::from(b)];
            ctx.vr[usize::from(d)] = [va[0], vb[0], va[1], vb[1]];
        }
        Opcode::Vmrglw | Opcode::Vmrglw128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr[usize::from(a)];
            let vb = ctx.vr[usize::from(b)];
            ctx.vr[usize::from(d)] = [va[2], vb[2], va[3], vb[3]];
        }
        Opcode::Vmrghh => {
            let ba = ctx.vr_bytes(insn.ra());
            let bb = ctx.vr_bytes(insn.rb());
            let mut out = [0u8; 16];
            for i in 0..4 {
                out[i * 4..i * 4 + 2].copy_from_slice(&ba[i * 2..i * 2 + 2]);
                out[i * 4 + 2..i * 4 + 4].copy_from_slice(&bb[i * 2..i * 2 + 2]);
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vmrglh => {
            let ba = ctx.vr_bytes(insn.ra());
            let bb = ctx.vr_bytes(insn.rb());
            let mut out = [0u8; 16];
            for i in 0..4 {
                out[i * 4..i * 4 + 2].copy_from_slice(&ba[8 + i * 2..8 + i * 2 + 2]);
                out[i * 4 + 2..i * 4 + 4].copy_from_slice(&bb[8 + i * 2..8 + i * 2 + 2]);
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vmrghb => {
            let ba = ctx.vr_bytes(insn.ra());
            let bb = ctx.vr_bytes(insn.rb());
            let mut out = [0u8; 16];
            for i in 0..8 {
                out[i * 2] = ba[i];
                out[i * 2 + 1] = bb[i];
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vmrglb => {
            let ba = ctx.vr_bytes(insn.ra());
            let bb = ctx.vr_bytes(insn.rb());
            let mut out = [0u8; 16];
            for i in 0..8 {
                out[i * 2] = ba[8 + i];
                out[i * 2 + 1] = bb[8 + i];
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vrlw | Opcode::Vrlw128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr[usize::from(a)];
            let vb = ctx.vr[usize::from(b)];
            ctx.vr[usize::from(d)] = [
                va[0].rotate_left(vb[0] & 31),
                va[1].rotate_left(vb[1] & 31),
                va[2].rotate_left(vb[2] & 31),
                va[3].rotate_left(vb[3] & 31),
            ];
        }
        Opcode::Vslw | Opcode::Vslw128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr[usize::from(a)];
            let vb = ctx.vr[usize::from(b)];
            ctx.vr[usize::from(d)] = [
                va[0] << (vb[0] & 31),
                va[1] << (vb[1] & 31),
                va[2] << (vb[2] & 31),
                va[3] << (vb[3] & 31),
            ];
        }
        Opcode::Vsrw | Opcode::Vsrw128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr[usize::from(a)];
            let vb = ctx.vr[usize::from(b)];
            ctx.vr[usize::from(d)] = [
                va[0] >> (vb[0] & 31),
                va[1] >> (vb[1] & 31),
                va[2] >> (vb[2] & 31),
                va[3] >> (vb[3] & 31),
            ];
        }
        Opcode::Vsraw | Opcode::Vsraw128 => {
            let (d, a, b) = v_dab(insn);
            let va = ctx.vr[usize::from(a)];
            let vb = ctx.vr[usize::from(b)];
            ctx.vr[usize::from(d)] = [
                ((va[0] as i32) >> (vb[0] & 31)) as u32,
                ((va[1] as i32) >> (vb[1] & 31)) as u32,
                ((va[2] as i32) >> (vb[2] & 31)) as u32,
                ((va[3] as i32) >> (vb[3] & 31)) as u32,
            ];
        }
        Opcode::Vslo | Opcode::Vslo128 => {
            let (d, a, b) = v_dab(insn);
            let ba = ctx.vr_bytes(a);
            let sh = usize::from((ctx.vr_bytes(b)[15] >> 3) & 0xF);
            let mut out = [0u8; 16];
            out[..(16 - sh)].copy_from_slice(&ba[sh..16]);
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vsro | Opcode::Vsro128 => {
            let (d, a, b) = v_dab(insn);
            let ba = ctx.vr_bytes(a);
            let sh = usize::from((ctx.vr_bytes(b)[15] >> 3) & 0xF);
            let mut out = [0u8; 16];
            out[sh..16].copy_from_slice(&ba[..(16 - sh)]);
            ctx.set_vr_bytes(d, out);
        }

        // --- Vector comparisons (AltiVec + VMX128) ---
        Opcode::Vcmpeqfp | Opcode::Vcmpeqfp128 => {
            let (d, a, b, rc) = v_cmp_args(insn);
            let (va, vb) = (ctx.vr_f32(a), ctx.vr_f32(b));
            let res = [
                mask32(va[0] == vb[0]),
                mask32(va[1] == vb[1]),
                mask32(va[2] == vb[2]),
                mask32(va[3] == vb[3]),
            ];
            ctx.vr[usize::from(d)] = res;
            if rc {
                set_cr6_from_masks(ctx, res);
            }
        }
        Opcode::Vcmpgefp | Opcode::Vcmpgefp128 => {
            let (d, a, b, rc) = v_cmp_args(insn);
            let (va, vb) = (ctx.vr_f32(a), ctx.vr_f32(b));
            let res = [
                mask32(va[0] >= vb[0]),
                mask32(va[1] >= vb[1]),
                mask32(va[2] >= vb[2]),
                mask32(va[3] >= vb[3]),
            ];
            ctx.vr[usize::from(d)] = res;
            if rc {
                set_cr6_from_masks(ctx, res);
            }
        }
        Opcode::Vcmpgtfp | Opcode::Vcmpgtfp128 => {
            let (d, a, b, rc) = v_cmp_args(insn);
            let (va, vb) = (ctx.vr_f32(a), ctx.vr_f32(b));
            let res = [
                mask32(va[0] > vb[0]),
                mask32(va[1] > vb[1]),
                mask32(va[2] > vb[2]),
                mask32(va[3] > vb[3]),
            ];
            ctx.vr[usize::from(d)] = res;
            if rc {
                set_cr6_from_masks(ctx, res);
            }
        }
        Opcode::Vcmpbfp | Opcode::Vcmpbfp128 => {
            let (d, a, b, rc) = v_cmp_args(insn);
            let (va, vb) = (ctx.vr_f32(a), ctx.vr_f32(b));
            let mut res = [0u32; 4];
            let mut all_in_bounds = true;
            for i in 0..4 {
                let mut r = 0u32;
                if !va[i].le(&vb[i]) {
                    r |= 0x8000_0000;
                }
                if !va[i].ge(&-vb[i]) {
                    r |= 0x4000_0000;
                }
                if r != 0 {
                    all_in_bounds = false;
                }
                res[i] = r;
            }
            ctx.vr[usize::from(d)] = res;
            if rc {
                ctx.set_cr_field(6, if all_in_bounds { 0b0010 } else { 0 });
            }
        }
        Opcode::Vcmpequw | Opcode::Vcmpequw128 => {
            let (d, a, b, rc) = v_cmp_args(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            let res = [
                mask32(va[0] == vb[0]),
                mask32(va[1] == vb[1]),
                mask32(va[2] == vb[2]),
                mask32(va[3] == vb[3]),
            ];
            ctx.vr[usize::from(d)] = res;
            if rc {
                set_cr6_from_masks(ctx, res);
            }
        }
        Opcode::Vcmpequb => {
            let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
            let mut out = [0u8; 16];
            for i in 0..16 {
                out[i] = if ba[i] == bb[i] { 0xFF } else { 0 };
            }
            ctx.set_vr_bytes(insn.rt(), out);
            if insn.vc_rc() {
                set_cr6_from_bytes(ctx, out);
            }
        }
        Opcode::Vcmpequh => {
            let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
            let mut out = [0u8; 16];
            for i in 0..8 {
                let eq = ba[i * 2] == bb[i * 2] && ba[i * 2 + 1] == bb[i * 2 + 1];
                let v = if eq { 0xFF } else { 0 };
                out[i * 2] = v;
                out[i * 2 + 1] = v;
            }
            ctx.set_vr_bytes(insn.rt(), out);
            if insn.vc_rc() {
                set_cr6_from_bytes(ctx, out);
            }
        }
        Opcode::Vcmpgtuw => {
            let (va, vb) = (
                ctx.vr[usize::from(insn.ra())],
                ctx.vr[usize::from(insn.rb())],
            );
            let res = [
                mask32(va[0] > vb[0]),
                mask32(va[1] > vb[1]),
                mask32(va[2] > vb[2]),
                mask32(va[3] > vb[3]),
            ];
            ctx.vr[usize::from(insn.rt())] = res;
            if insn.vc_rc() {
                set_cr6_from_masks(ctx, res);
            }
        }
        Opcode::Vcmpgtsw => {
            let (va, vb) = (
                ctx.vr[usize::from(insn.ra())],
                ctx.vr[usize::from(insn.rb())],
            );
            let res = [
                mask32((va[0] as i32) > (vb[0] as i32)),
                mask32((va[1] as i32) > (vb[1] as i32)),
                mask32((va[2] as i32) > (vb[2] as i32)),
                mask32((va[3] as i32) > (vb[3] as i32)),
            ];
            ctx.vr[usize::from(insn.rt())] = res;
            if insn.vc_rc() {
                set_cr6_from_masks(ctx, res);
            }
        }
        Opcode::Vcmpgtub | Opcode::Vcmpgtsb => {
            let signed = insn.opcode == Opcode::Vcmpgtsb;
            let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
            let mut out = [0u8; 16];
            for i in 0..16 {
                let gt = if signed {
                    (ba[i] as i8) > (bb[i] as i8)
                } else {
                    ba[i] > bb[i]
                };
                out[i] = if gt { 0xFF } else { 0 };
            }
            ctx.set_vr_bytes(insn.rt(), out);
            if insn.vc_rc() {
                set_cr6_from_bytes(ctx, out);
            }
        }
        Opcode::Vcmpgtuh | Opcode::Vcmpgtsh => {
            let signed = insn.opcode == Opcode::Vcmpgtsh;
            let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
            let mut out = [0u8; 16];
            for i in 0..8 {
                let a = u16::from_be_bytes([ba[i * 2], ba[i * 2 + 1]]);
                let b = u16::from_be_bytes([bb[i * 2], bb[i * 2 + 1]]);
                let gt = if signed {
                    (a as i16) > (b as i16)
                } else {
                    a > b
                };
                let v = if gt { 0xFF } else { 0 };
                out[i * 2] = v;
                out[i * 2 + 1] = v;
            }
            ctx.set_vr_bytes(insn.rt(), out);
            if insn.vc_rc() {
                set_cr6_from_bytes(ctx, out);
            }
        }

        // --- Integer AltiVec arithmetic (u8 / u16 / u32 / i8 / i16 / i32) ---
        Opcode::Vaddubm => bin_u8(ctx, insn, u8::wrapping_add),
        Opcode::Vsububm => bin_u8(ctx, insn, u8::wrapping_sub),
        Opcode::Vaddubs => bin_u8(ctx, insn, u8::saturating_add),
        Opcode::Vsububs => bin_u8(ctx, insn, u8::saturating_sub),
        Opcode::Vaddsbs => bin_i8(ctx, insn, i8::saturating_add),
        Opcode::Vsubsbs => bin_i8(ctx, insn, i8::saturating_sub),
        Opcode::Vmaxub => bin_u8(ctx, insn, u8::max),
        Opcode::Vminub => bin_u8(ctx, insn, u8::min),
        Opcode::Vmaxsb => bin_i8(ctx, insn, i8::max),
        Opcode::Vminsb => bin_i8(ctx, insn, i8::min),
        Opcode::Vavgub => bin_u8(ctx, insn, |a, b| {
            ((u16::from(a) + u16::from(b) + 1) >> 1) as u8
        }),
        Opcode::Vavgsb => bin_i8(ctx, insn, |a, b| {
            ((i16::from(a) + i16::from(b) + 1) >> 1) as i8
        }),
        Opcode::Vrlb => bin_u8(ctx, insn, |a, b| a.rotate_left(u32::from(b & 7))),
        Opcode::Vslb => bin_u8(ctx, insn, |a, b| a << (b & 7)),
        Opcode::Vsrb => bin_u8(ctx, insn, |a, b| a >> (b & 7)),
        Opcode::Vsrab => bin_i8(ctx, insn, |a, b| a >> ((b as u8) & 7)),

        Opcode::Vadduhm => bin_u16(ctx, insn, u16::wrapping_add),
        Opcode::Vsubuhm => bin_u16(ctx, insn, u16::wrapping_sub),
        Opcode::Vadduhs => bin_u16(ctx, insn, u16::saturating_add),
        Opcode::Vsubuhs => bin_u16(ctx, insn, u16::saturating_sub),
        Opcode::Vaddshs => bin_i16(ctx, insn, i16::saturating_add),
        Opcode::Vsubshs => bin_i16(ctx, insn, i16::saturating_sub),
        Opcode::Vmaxuh => bin_u16(ctx, insn, u16::max),
        Opcode::Vminuh => bin_u16(ctx, insn, u16::min),
        Opcode::Vmaxsh => bin_i16(ctx, insn, i16::max),
        Opcode::Vminsh => bin_i16(ctx, insn, i16::min),
        Opcode::Vavguh => bin_u16(ctx, insn, |a, b| {
            ((u32::from(a) + u32::from(b) + 1) >> 1) as u16
        }),
        Opcode::Vavgsh => bin_i16(ctx, insn, |a, b| {
            ((i32::from(a) + i32::from(b) + 1) >> 1) as i16
        }),
        Opcode::Vrlh => bin_u16(ctx, insn, |a, b| a.rotate_left(u32::from(b & 15))),
        Opcode::Vslh => bin_u16(ctx, insn, |a, b| a << (b & 15)),
        Opcode::Vsrh => bin_u16(ctx, insn, |a, b| a >> (b & 15)),
        Opcode::Vsrah => bin_i16(ctx, insn, |a, b| a >> ((b as u16) & 15)),

        Opcode::Vadduwm => bin_u32(ctx, insn, u32::wrapping_add),
        Opcode::Vsubuwm => bin_u32(ctx, insn, u32::wrapping_sub),
        Opcode::Vadduws => bin_u32(ctx, insn, u32::saturating_add),
        Opcode::Vsubuws => bin_u32(ctx, insn, u32::saturating_sub),
        Opcode::Vaddsws => bin_i32(ctx, insn, i32::saturating_add),
        Opcode::Vsubsws => bin_i32(ctx, insn, i32::saturating_sub),
        Opcode::Vaddcuw => bin_u32(ctx, insn, |a, b| u32::from(a.overflowing_add(b).1)),
        Opcode::Vsubcuw => bin_u32(ctx, insn, |a, b| u32::from(a >= b)),
        Opcode::Vmaxuw => bin_u32(ctx, insn, u32::max),
        Opcode::Vminuw => bin_u32(ctx, insn, u32::min),
        Opcode::Vmaxsw => bin_i32(ctx, insn, i32::max),
        Opcode::Vminsw => bin_i32(ctx, insn, i32::min),
        Opcode::Vavguw => bin_u32(ctx, insn, |a, b| {
            ((u64::from(a) + u64::from(b) + 1) >> 1) as u32
        }),
        Opcode::Vavgsw => bin_i32(ctx, insn, |a, b| {
            ((i64::from(a) + i64::from(b) + 1) >> 1) as i32
        }),

        // --- Pack / Unpack (AltiVec + VMX128) ---
        Opcode::Vpkuhum | Opcode::Vpkuhum128 => {
            let (d, a, b) = v_dab(insn);
            let (ba, bb) = (ctx.vr_bytes(a), ctx.vr_bytes(b));
            let mut out = [0u8; 16];
            for i in 0..8 {
                out[i] = ba[i * 2 + 1];
                out[8 + i] = bb[i * 2 + 1];
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vpkuhus | Opcode::Vpkuhus128 => {
            let (d, a, b) = v_dab(insn);
            let (ba, bb) = (ctx.vr_bytes(a), ctx.vr_bytes(b));
            let mut out = [0u8; 16];
            for i in 0..8 {
                out[i] = u16::from_be_bytes([ba[i * 2], ba[i * 2 + 1]]).min(255) as u8;
                out[8 + i] = u16::from_be_bytes([bb[i * 2], bb[i * 2 + 1]]).min(255) as u8;
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vpkshus | Opcode::Vpkshus128 => {
            let (d, a, b) = v_dab(insn);
            let (ba, bb) = (ctx.vr_bytes(a), ctx.vr_bytes(b));
            let mut out = [0u8; 16];
            for i in 0..8 {
                out[i] = i16::from_be_bytes([ba[i * 2], ba[i * 2 + 1]]).clamp(0, 255) as u8;
                out[8 + i] = i16::from_be_bytes([bb[i * 2], bb[i * 2 + 1]]).clamp(0, 255) as u8;
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vpkshss | Opcode::Vpkshss128 => {
            let (d, a, b) = v_dab(insn);
            let (ba, bb) = (ctx.vr_bytes(a), ctx.vr_bytes(b));
            let mut out = [0u8; 16];
            for i in 0..8 {
                out[i] =
                    i16::from_be_bytes([ba[i * 2], ba[i * 2 + 1]]).clamp(-128, 127) as i8 as u8;
                out[8 + i] =
                    i16::from_be_bytes([bb[i * 2], bb[i * 2 + 1]]).clamp(-128, 127) as i8 as u8;
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vpkuwum | Opcode::Vpkuwum128 => {
            let (d, a, b) = v_dab(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            let mut out = [0u8; 16];
            for i in 0..4 {
                out[i * 2..i * 2 + 2].copy_from_slice(&(va[i] as u16).to_be_bytes());
                out[8 + i * 2..8 + i * 2 + 2].copy_from_slice(&(vb[i] as u16).to_be_bytes());
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vpkuwus | Opcode::Vpkuwus128 => {
            let (d, a, b) = v_dab(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            let mut out = [0u8; 16];
            for i in 0..4 {
                out[i * 2..i * 2 + 2]
                    .copy_from_slice(&(va[i].min(u32::from(u16::MAX)) as u16).to_be_bytes());
                out[8 + i * 2..8 + i * 2 + 2]
                    .copy_from_slice(&(vb[i].min(u32::from(u16::MAX)) as u16).to_be_bytes());
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vpkswus | Opcode::Vpkswus128 => {
            let (d, a, b) = v_dab(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            let mut out = [0u8; 16];
            for i in 0..4 {
                out[i * 2..i * 2 + 2].copy_from_slice(
                    &((va[i] as i32).clamp(0, i32::from(u16::MAX)) as u16).to_be_bytes(),
                );
                out[8 + i * 2..8 + i * 2 + 2].copy_from_slice(
                    &((vb[i] as i32).clamp(0, i32::from(u16::MAX)) as u16).to_be_bytes(),
                );
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vpkswss | Opcode::Vpkswss128 => {
            let (d, a, b) = v_dab(insn);
            let (va, vb) = (ctx.vr[usize::from(a)], ctx.vr[usize::from(b)]);
            let mut out = [0u8; 16];
            for i in 0..4 {
                out[i * 2..i * 2 + 2].copy_from_slice(
                    &((va[i] as i32).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16)
                        .to_be_bytes(),
                );
                out[8 + i * 2..8 + i * 2 + 2].copy_from_slice(
                    &((vb[i] as i32).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16)
                        .to_be_bytes(),
                );
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vupkhsb | Opcode::Vupkhsb128 => {
            let (d, b) = v_db(insn);
            let bb = ctx.vr_bytes(b);
            let mut out = [0u8; 16];
            for i in 0..8 {
                let s = i16::from(bb[i] as i8).to_be_bytes();
                out[i * 2..i * 2 + 2].copy_from_slice(&s);
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vupklsb | Opcode::Vupklsb128 => {
            let (d, b) = v_db(insn);
            let bb = ctx.vr_bytes(b);
            let mut out = [0u8; 16];
            for i in 0..8 {
                let s = i16::from(bb[8 + i] as i8).to_be_bytes();
                out[i * 2..i * 2 + 2].copy_from_slice(&s);
            }
            ctx.set_vr_bytes(d, out);
        }
        Opcode::Vupkhsh | Opcode::Vupkhsh128 => {
            let (d, b) = v_db(insn);
            let bb = ctx.vr_bytes(b);
            let mut out = [0u32; 4];
            for (i, slot) in out.iter_mut().enumerate() {
                *slot = i32::from(i16::from_be_bytes([bb[i * 2], bb[i * 2 + 1]])) as u32;
            }
            ctx.vr[usize::from(d)] = out;
        }
        Opcode::Vupklsh | Opcode::Vupklsh128 => {
            let (d, b) = v_db(insn);
            let bb = ctx.vr_bytes(b);
            let mut out = [0u32; 4];
            for (i, slot) in out.iter_mut().enumerate() {
                *slot = i32::from(i16::from_be_bytes([bb[8 + i * 2], bb[8 + i * 2 + 1]])) as u32;
            }
            ctx.vr[usize::from(d)] = out;
        }

        // --- D3D packed vertex formats (`vpkd3d128` / `vupkd3d128`) ---
        Opcode::Vpkd3d128 => {
            exec_vpkd3d128(ctx, insn);
        }
        Opcode::Vupkd3d128 => {
            exec_vupkd3d128(ctx, insn);
        }

        // --- Remaining AltiVec mul / sum / shift-bit / VSCR ---
        Opcode::Vsl => {
            let ba = ctx.vr_bytes(insn.ra());
            let sh = ctx.vr_bytes(insn.rb())[15] & 7;
            let mut out = [0u8; 16];
            for i in 0..16 {
                let next = if i + 1 < 16 { ba[i + 1] } else { 0 };
                out[i] = if sh == 0 {
                    ba[i]
                } else {
                    (ba[i] << sh) | (next >> (8 - sh))
                };
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vsr => {
            let ba = ctx.vr_bytes(insn.ra());
            let sh = ctx.vr_bytes(insn.rb())[15] & 7;
            let mut out = [0u8; 16];
            for i in 0..16 {
                let prev = if i > 0 { ba[i - 1] } else { 0 };
                out[i] = if sh == 0 {
                    ba[i]
                } else {
                    (ba[i] >> sh) | (prev << (8 - sh))
                };
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vmuloub | Opcode::Vmuleub | Opcode::Vmulosb | Opcode::Vmulesb => {
            let odd = matches!(insn.opcode, Opcode::Vmuloub | Opcode::Vmulosb);
            let signed = matches!(insn.opcode, Opcode::Vmulosb | Opcode::Vmulesb);
            let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
            let mut out = [0u8; 16];
            for i in 0..8 {
                let idx = i * 2 + usize::from(odd);
                let prod = if signed {
                    (i16::from(ba[idx] as i8) * i16::from(bb[idx] as i8)) as u16
                } else {
                    u16::from(ba[idx]) * u16::from(bb[idx])
                };
                out[i * 2..i * 2 + 2].copy_from_slice(&prod.to_be_bytes());
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vmulouh | Opcode::Vmuleuh | Opcode::Vmulosh | Opcode::Vmulesh => {
            let odd = matches!(insn.opcode, Opcode::Vmulouh | Opcode::Vmulosh);
            let signed = matches!(insn.opcode, Opcode::Vmulosh | Opcode::Vmulesh);
            let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
            let mut out = [0u32; 4];
            for (i, slot) in out.iter_mut().enumerate() {
                let idx = (i * 2 + usize::from(odd)) * 2;
                let a = u16::from_be_bytes([ba[idx], ba[idx + 1]]);
                let b = u16::from_be_bytes([bb[idx], bb[idx + 1]]);
                *slot = if signed {
                    (i32::from(a as i16) * i32::from(b as i16)) as u32
                } else {
                    u32::from(a) * u32::from(b)
                };
            }
            ctx.vr[usize::from(insn.rt())] = out;
        }
        Opcode::Vmladduhm => {
            let (ba, bb, bc) = (
                ctx.vr_bytes(insn.ra()),
                ctx.vr_bytes(insn.rb()),
                ctx.vr_bytes(insn.fc()),
            );
            let mut out = [0u8; 16];
            for i in 0..8 {
                let a = u16::from_be_bytes([ba[i * 2], ba[i * 2 + 1]]);
                let b = u16::from_be_bytes([bb[i * 2], bb[i * 2 + 1]]);
                let c = u16::from_be_bytes([bc[i * 2], bc[i * 2 + 1]]);
                let r = a.wrapping_mul(b).wrapping_add(c);
                out[i * 2..i * 2 + 2].copy_from_slice(&r.to_be_bytes());
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vmhaddshs | Opcode::Vmhraddshs => {
            let round = if insn.opcode == Opcode::Vmhraddshs {
                0x4000i32
            } else {
                0
            };
            let (ba, bb, bc) = (
                ctx.vr_bytes(insn.ra()),
                ctx.vr_bytes(insn.rb()),
                ctx.vr_bytes(insn.fc()),
            );
            let mut out = [0u8; 16];
            for i in 0..8 {
                let a = i16::from_be_bytes([ba[i * 2], ba[i * 2 + 1]]);
                let b = i16::from_be_bytes([bb[i * 2], bb[i * 2 + 1]]);
                let c = i16::from_be_bytes([bc[i * 2], bc[i * 2 + 1]]);
                let prod = ((i32::from(a) * i32::from(b) + round) >> 15) + i32::from(c);
                let r = prod.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                out[i * 2..i * 2 + 2].copy_from_slice(&r.to_be_bytes());
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vmsumubm | Opcode::Vmsummbm => {
            let signed_a = insn.opcode == Opcode::Vmsummbm;
            let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
            let vc = ctx.vr[usize::from(insn.fc())];
            let mut out = [0u32; 4];
            for i in 0..4 {
                let mut acc = vc[i] as i32;
                for j in 0..4 {
                    let a = if signed_a {
                        i32::from(ba[i * 4 + j] as i8)
                    } else {
                        i32::from(ba[i * 4 + j])
                    };
                    acc = acc.wrapping_add(a * i32::from(bb[i * 4 + j]));
                }
                out[i] = acc as u32;
            }
            ctx.vr[usize::from(insn.rt())] = out;
        }
        Opcode::Vmsumuhm | Opcode::Vmsumuhs | Opcode::Vmsumshm | Opcode::Vmsumshs => {
            let signed = matches!(insn.opcode, Opcode::Vmsumshm | Opcode::Vmsumshs);
            let sat = matches!(insn.opcode, Opcode::Vmsumuhs | Opcode::Vmsumshs);
            let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
            let vc = ctx.vr[usize::from(insn.fc())];
            let mut out = [0u32; 4];
            for i in 0..4 {
                let a0 = u16::from_be_bytes([ba[i * 4], ba[i * 4 + 1]]);
                let a1 = u16::from_be_bytes([ba[i * 4 + 2], ba[i * 4 + 3]]);
                let b0 = u16::from_be_bytes([bb[i * 4], bb[i * 4 + 1]]);
                let b1 = u16::from_be_bytes([bb[i * 4 + 2], bb[i * 4 + 3]]);
                out[i] = if signed {
                    let sum = i64::from(a0 as i16) * i64::from(b0 as i16)
                        + i64::from(a1 as i16) * i64::from(b1 as i16)
                        + i64::from(vc[i] as i32);
                    if sat {
                        sum.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32 as u32
                    } else {
                        sum as u32
                    }
                } else {
                    let sum = u64::from(a0) * u64::from(b0)
                        + u64::from(a1) * u64::from(b1)
                        + u64::from(vc[i]);
                    if sat {
                        sum.min(u64::from(u32::MAX)) as u32
                    } else {
                        sum as u32
                    }
                };
            }
            ctx.vr[usize::from(insn.rt())] = out;
        }
        Opcode::Vsum4ubs | Opcode::Vsum4sbs | Opcode::Vsum4shs => {
            let ba = ctx.vr_bytes(insn.ra());
            let vb = ctx.vr[usize::from(insn.rb())];
            let mut out = [0u32; 4];
            for i in 0..4 {
                out[i] = match insn.opcode {
                    Opcode::Vsum4ubs => {
                        let s = u64::from(ba[i * 4])
                            + u64::from(ba[i * 4 + 1])
                            + u64::from(ba[i * 4 + 2])
                            + u64::from(ba[i * 4 + 3])
                            + u64::from(vb[i]);
                        s.min(u64::from(u32::MAX)) as u32
                    }
                    Opcode::Vsum4sbs => {
                        let s = i64::from(ba[i * 4] as i8)
                            + i64::from(ba[i * 4 + 1] as i8)
                            + i64::from(ba[i * 4 + 2] as i8)
                            + i64::from(ba[i * 4 + 3] as i8)
                            + i64::from(vb[i] as i32);
                        s.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32 as u32
                    }
                    _ => {
                        let h0 = i16::from_be_bytes([ba[i * 4], ba[i * 4 + 1]]);
                        let h1 = i16::from_be_bytes([ba[i * 4 + 2], ba[i * 4 + 3]]);
                        let s = i64::from(h0) + i64::from(h1) + i64::from(vb[i] as i32);
                        s.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32 as u32
                    }
                };
            }
            ctx.vr[usize::from(insn.rt())] = out;
        }
        Opcode::Vsum2sws => {
            let va = ctx.vr[usize::from(insn.ra())];
            let vb = ctx.vr[usize::from(insn.rb())];
            let s1 = (i64::from(va[0] as i32) + i64::from(va[1] as i32) + i64::from(vb[1] as i32))
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32 as u32;
            let s3 = (i64::from(va[2] as i32) + i64::from(va[3] as i32) + i64::from(vb[3] as i32))
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32 as u32;
            ctx.vr[usize::from(insn.rt())] = [0, s1, 0, s3];
        }
        Opcode::Vsumsws => {
            let va = ctx.vr[usize::from(insn.ra())];
            let vb = ctx.vr[usize::from(insn.rb())];
            let s = (i64::from(va[0] as i32)
                + i64::from(va[1] as i32)
                + i64::from(va[2] as i32)
                + i64::from(va[3] as i32)
                + i64::from(vb[3] as i32))
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32 as u32;
            ctx.vr[usize::from(insn.rt())] = [0, 0, 0, s];
        }
        Opcode::Vpkpx | Opcode::Vupkhpx | Opcode::Vupklpx => {
            exec_pixel_pack(ctx, insn);
        }
        Opcode::Mfvscr => {
            ctx.vr[usize::from(insn.rt())] = [0, 0, 0, ctx.vscr];
        }
        Opcode::Mtvscr => {
            ctx.vscr = ctx.vr[usize::from(insn.rb())][3];
        }
        _ => return false,
    }
    true
}

#[inline]
const fn mask32(cond: bool) -> u32 {
    if cond { 0xFFFF_FFFF } else { 0 }
}

#[inline]
fn set_cr6_from_masks(ctx: &mut CpuContext, res: [u32; 4]) {
    let all_true = res.iter().all(|&x| x == 0xFFFF_FFFF);
    let all_false = res.iter().all(|&x| x == 0);
    let bits = if all_true {
        0b1000
    } else if all_false {
        0b0010
    } else {
        0
    };
    ctx.set_cr_field(6, bits);
}

#[inline]
fn set_cr6_from_bytes(ctx: &mut CpuContext, res: [u8; 16]) {
    let all_true = res.iter().all(|&x| x == 0xFF);
    let all_false = res.iter().all(|&x| x == 0);
    let bits = if all_true {
        0b1000
    } else if all_false {
        0b0010
    } else {
        0
    };
    ctx.set_cr_field(6, bits);
}

#[inline]
const fn v_dab(insn: Instruction) -> (u8, u8, u8) {
    if insn.opcode.is_vmx128() {
        (insn.vd128(), insn.va128(), insn.vb128())
    } else {
        (insn.rt(), insn.ra(), insn.rb())
    }
}

#[inline]
const fn v_db(insn: Instruction) -> (u8, u8) {
    if insn.opcode.is_vmx128() {
        (insn.vd128(), insn.vb128())
    } else {
        (insn.rt(), insn.rb())
    }
}

#[inline]
const fn v_cmp_args(insn: Instruction) -> (u8, u8, u8, bool) {
    if insn.opcode.is_vmx128() {
        (insn.vd128(), insn.va128(), insn.vb128(), insn.vx128_rc())
    } else {
        (insn.rt(), insn.ra(), insn.rb(), insn.vc_rc())
    }
}

fn bin_u8(ctx: &mut CpuContext, insn: Instruction, f: impl Fn(u8, u8) -> u8) {
    let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = f(ba[i], bb[i]);
    }
    ctx.set_vr_bytes(insn.rt(), out);
}

fn bin_i8(ctx: &mut CpuContext, insn: Instruction, f: impl Fn(i8, i8) -> i8) {
    let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = f(ba[i] as i8, bb[i] as i8) as u8;
    }
    ctx.set_vr_bytes(insn.rt(), out);
}

fn bin_u16(ctx: &mut CpuContext, insn: Instruction, f: impl Fn(u16, u16) -> u16) {
    let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
    let mut out = [0u8; 16];
    for i in 0..8 {
        let a = u16::from_be_bytes([ba[i * 2], ba[i * 2 + 1]]);
        let b = u16::from_be_bytes([bb[i * 2], bb[i * 2 + 1]]);
        out[i * 2..i * 2 + 2].copy_from_slice(&f(a, b).to_be_bytes());
    }
    ctx.set_vr_bytes(insn.rt(), out);
}

fn bin_i16(ctx: &mut CpuContext, insn: Instruction, f: impl Fn(i16, i16) -> i16) {
    let (ba, bb) = (ctx.vr_bytes(insn.ra()), ctx.vr_bytes(insn.rb()));
    let mut out = [0u8; 16];
    for i in 0..8 {
        let a = i16::from_be_bytes([ba[i * 2], ba[i * 2 + 1]]);
        let b = i16::from_be_bytes([bb[i * 2], bb[i * 2 + 1]]);
        out[i * 2..i * 2 + 2].copy_from_slice(&f(a, b).to_be_bytes());
    }
    ctx.set_vr_bytes(insn.rt(), out);
}

fn bin_u32(ctx: &mut CpuContext, insn: Instruction, f: impl Fn(u32, u32) -> u32) {
    let (va, vb) = (
        ctx.vr[usize::from(insn.ra())],
        ctx.vr[usize::from(insn.rb())],
    );
    ctx.vr[usize::from(insn.rt())] = [
        f(va[0], vb[0]),
        f(va[1], vb[1]),
        f(va[2], vb[2]),
        f(va[3], vb[3]),
    ];
}

fn bin_i32(ctx: &mut CpuContext, insn: Instruction, f: impl Fn(i32, i32) -> i32) {
    let (va, vb) = (
        ctx.vr[usize::from(insn.ra())],
        ctx.vr[usize::from(insn.rb())],
    );
    ctx.vr[usize::from(insn.rt())] = [
        f(va[0] as i32, vb[0] as i32) as u32,
        f(va[1] as i32, vb[1] as i32) as u32,
        f(va[2] as i32, vb[2] as i32) as u32,
        f(va[3] as i32, vb[3] as i32) as u32,
    ];
}

fn exec_pixel_pack(ctx: &mut CpuContext, insn: Instruction) {
    match insn.opcode {
        Opcode::Vpkpx => {
            let (va, vb) = (
                ctx.vr[usize::from(insn.ra())],
                ctx.vr[usize::from(insn.rb())],
            );
            let pack = |w: u32| -> u16 {
                let a = ((w >> 24) & 1) as u16;
                let r = ((w >> 19) & 0x1F) as u16;
                let g = ((w >> 11) & 0x1F) as u16;
                let b = ((w >> 3) & 0x1F) as u16;
                (a << 15) | (r << 10) | (g << 5) | b
            };
            let mut out = [0u8; 16];
            for i in 0..4 {
                out[i * 2..i * 2 + 2].copy_from_slice(&pack(va[i]).to_be_bytes());
                out[8 + i * 2..8 + i * 2 + 2].copy_from_slice(&pack(vb[i]).to_be_bytes());
            }
            ctx.set_vr_bytes(insn.rt(), out);
        }
        Opcode::Vupkhpx | Opcode::Vupklpx => {
            let bb = ctx.vr_bytes(insn.rb());
            let base = if insn.opcode == Opcode::Vupklpx { 8 } else { 0 };
            let mut out = [0u32; 4];
            for (i, slot) in out.iter_mut().enumerate() {
                let p = u16::from_be_bytes([bb[base + i * 2], bb[base + i * 2 + 1]]);
                let a = if (p & 0x8000) != 0 { 0xFFu32 } else { 0 };
                let r = u32::from((p >> 10) & 0x1F);
                let g = u32::from((p >> 5) & 0x1F);
                let b = u32::from(p & 0x1F);
                *slot = (a << 24) | (r << 16) | (g << 8) | b;
            }
            ctx.vr[usize::from(insn.rt())] = out;
        }
        _ => {}
    }
}

/// Implements Xenon `vpkd3d128` as Xenia's `PackD3D*`: the source floats sit on a bias (3.0, so the
/// value is in the low bits), saturate to what the type holds, and the 32 or 64 packed bits
/// replace the words `shift` from the right in `vD`.
fn exec_vpkd3d128(ctx: &mut CpuContext, insn: Instruction) {
    let d = insn.vd128();
    let (kind, pack) = (insn.ra() >> 2, insn.ra() & 3);
    let vb = ctx.vr[usize::from(insn.vb128())];
    // `i` as the low bits of a float in `lo..=hi` (given as bits); NaN packs as `lo`.
    let sat = |i: usize, lo: u32, hi: u32| {
        let (lo, hi) = (f32::from_bits(lo), f32::from_bits(hi));
        f32::from_bits(vb[i]).max(lo).min(hi).to_bits()
    };
    let byte = |i| sat(i, 0x4040_0000, 0x4040_00FF) & 0xFF;
    let short = |i| sat(i, 0x403F_8001, 0x4040_7FFF) & 0xFFFF;
    let ten = |i| sat(i, 0x403F_FE01, 0x4040_01FF) & 0x3FF;
    let twenty = |i| u64::from(sat(i, 0x4038_0001, 0x4047_FFFF) & 0xF_FFFF);
    let half = |i: usize| u32::from(f32_to_f16(f32::from_bits(vb[i])));
    // The packed value in the low bits, as `[high word, low word]`.
    let [hi, lo] = match kind {
        // D3DCOLOR: ARGB
        0 => [0, byte(3) << 24 | byte(0) << 16 | byte(1) << 8 | byte(2)],
        // NORMSHORT2
        1 => [0, short(0) << 16 | short(1)],
        // NORMPACKED32 (2:10:10:10)
        2 => {
            let w = sat(3, 0x4040_0000, 0x4040_0003) & 3;
            [0, w << 30 | ten(2) << 20 | ten(1) << 10 | ten(0)]
        }
        // FLOAT16_2
        3 => [0, half(0) << 16 | half(1)],
        // NORMSHORT4
        4 => [short(0) << 16 | short(1), short(2) << 16 | short(3)],
        // FLOAT16_4
        5 => [half(0) << 16 | half(1), half(2) << 16 | half(3)],
        // NORMPACKED64 (4:20:20:20)
        _ => {
            let w = u64::from(sat(3, 0x4040_0000, 0x4040_000F) & 0xF);
            let v = w << 60 | twenty(2) << 40 | twenty(1) << 20 | twenty(0);
            [(v >> 32) as u32, v as u32]
        }
    };
    let vd = &mut ctx.vr[usize::from(d)];
    let at = 3 - usize::from(insn.vx128_z());
    match pack {
        0 => {}
        1 => vd[at] = lo,
        // 64 bits that would start left of the register: mode 2 keeps the low word, mode 3 the
        // high one, in the far word.
        2 if at == 0 => vd[0] = lo,
        _ if at == 0 => vd[3] = hi,
        _ => (vd[at - 1], vd[at]) = (hi, lo),
    }
}

/// Implements Xenon `vupkd3d128` as Xenia's `UnpackD3D*`: the packed value in the low bits of `vB`
/// becomes floats on a bias (3.0 for the signed fields, 1.0 for the unsigned), for the game to
/// subtract and scale.
fn exec_vupkd3d128(ctx: &mut CpuContext, insn: Instruction) {
    const ONE: u32 = 0x3F80_0000;
    let [.., w2, w3] = ctx.vr[usize::from(insn.vb128())];
    // A signed field of `bits` bits on 3.0; its most negative value is NaN.
    let signed = |v: u32, bits: u32| {
        let v = ((v << (32 - bits)) as i32) >> (32 - bits);
        if v == -1 << (bits - 1) {
            0x7FC0_0000
        } else {
            0x4040_0000u32.wrapping_add_signed(v)
        }
    };
    let short = |w: u32| signed(w & 0xFFFF, 16);
    let half = |w: u32| f16_to_f32(w as u16).to_bits();
    ctx.vr[usize::from(insn.vd128())] = match insn.ra() >> 2 {
        // D3DCOLOR: ARGB to RGBA
        0 => [16, 8, 0, 24].map(|sh| ONE | (w3 >> sh) & 0xFF),
        // NORMSHORT2
        1 => [short(w3 >> 16), short(w3), 0, ONE],
        // NORMPACKED32 (2:10:10:10)
        2 => [
            signed(w3, 10),
            signed(w3 >> 10, 10),
            signed(w3 >> 20, 10),
            ONE | w3 >> 30,
        ],
        // FLOAT16_2
        3 => [half(w3 >> 16), half(w3), 0, ONE],
        // NORMSHORT4
        4 => [short(w2 >> 16), short(w2), short(w3 >> 16), short(w3)],
        // FLOAT16_4
        5 => [half(w2 >> 16), half(w2), half(w3 >> 16), half(w3)],
        // NORMPACKED64 (4:20:20:20)
        _ => [
            signed(w3, 20),
            signed(w3 >> 20 | w2 << 12, 20),
            signed(w2 >> 8, 20),
            ONE | w2 >> 28,
        ],
    };
}

fn f32_to_f16(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    let mant = bits & 0x007F_FFFF;
    if exp <= 0 {
        sign
    } else if exp >= 31 {
        sign | 0x7C00
    } else {
        sign | ((exp as u16) << 10) | ((mant >> 13) as u16)
    }
}

fn f16_to_f32(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let exp = u32::from((h >> 10) & 0x1F);
    let mant = u32::from(h & 0x3FF);
    if exp == 0 {
        f32::from_bits(sign)
    } else if exp == 31 {
        f32::from_bits(sign | 0x7F80_0000 | (mant << 13))
    } else {
        f32::from_bits(sign | ((exp + 112) << 23) | (mant << 13))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: u32 = 0x3F80_0000;
    const THREE: u32 = 0x4040_0000;

    fn run(raw: u32, vd: [u32; 4], vb: [u32; 4]) -> [u32; 4] {
        let mut ctx = CpuContext::new(std::ptr::null_mut(), std::ptr::null_mut());
        (ctx.vr[1], ctx.vr[2]) = (vd, vb);
        let insn = xenrust_ppc::decode(raw);
        match insn.opcode {
            Opcode::Vupkd3d128 => exec_vupkd3d128(&mut ctx, insn),
            Opcode::Vpkd3d128 => exec_vpkd3d128(&mut ctx, insn),
            o => panic!("{o:?}"),
        }
        ctx.vr[1]
    }

    /// `vupkd3d128 v1, v2, kind`
    fn unpack(kind: u32, vb: [u32; 4]) -> [u32; 4] {
        run(
            6 << 26 | 1 << 21 | (kind << 2) << 16 | 2 << 11 | 0x7F << 4,
            [0; 4],
            vb,
        )
    }

    /// `vpkd3d128 v1, v2, kind, pack, shift`, v1 holding 0xA0..0xA3.
    fn pack(kind: u32, pack: u32, shift: u32, vb: [u32; 4]) -> [u32; 4] {
        let imm = kind << 2 | pack;
        let raw = 6 << 26 | 1 << 21 | imm << 16 | 2 << 11 | 6 << 8 | shift << 6 | 1 << 4;
        run(raw, [0xA0, 0xA1, 0xA2, 0xA3], vb)
    }

    #[test]
    fn unpacked_d3d_values_sit_on_the_bias_of_their_type() {
        // Games take the bias off and scale: (x - 1.0) * 2^23 / 255 for a colour byte. With 3.0
        // Kinect Sports' light colours came out 2^24 / 255 = 65793 too big and the menu white.
        let argb = unpack(0, [0, 0, 0, 0x80FF_0102]);
        assert_eq!(argb, [ONE | 0xFF, ONE | 1, ONE | 2, ONE | 0x80]);
        // Shorts are signed, on 3.0; the two a NORMSHORT2 has no room for are 0 and 1.0.
        let s2 = unpack(1, [0, 0, 0, 0x7FFF_FFFF]);
        assert_eq!(s2, [THREE + 0x7FFF, THREE - 1, 0, ONE]);
        let s4 = unpack(4, [0, 0, 0x0001_FFFE, 0x8001_0000]);
        assert_eq!(s4, [THREE + 1, THREE - 2, THREE - 0x7FFF, THREE]);
        // 2:10:10:10: signed x, y, z on 3.0, unsigned w on 1.0.
        let u10 = unpack(2, [0, 0, 0, 3 << 30 | 1 << 20 | 0x3FF << 10 | 2]);
        assert_eq!(u10, [THREE + 2, THREE - 1, THREE + 1, ONE | 3]);
        // 4:20:20:20 in the low 64 bits.
        let u20 = unpack(6, [0, 0, 0x5000_01FF, 0xFFF0_0002]);
        assert_eq!(u20, [THREE + 2, THREE - 1, THREE + 1, ONE | 5]);
        // The most negative value of each is no number.
        assert!(f32::from_bits(unpack(1, [0, 0, 0, 0x8000_0000])[0]).is_nan());
    }

    #[test]
    fn packing_saturates_and_puts_32_or_64_bits_where_it_is_told() {
        let colour = [THREE | 0x11, THREE | 0x22, 0x4100_0000, 0]; // 8.0 and 0.0: out of range
        assert_eq!(pack(0, 1, 0, colour), [0xA0, 0xA1, 0xA2, 0x0011_22FF]);
        assert_eq!(pack(0, 1, 3, colour), [0x0011_22FF, 0xA1, 0xA2, 0xA3]);
        let shorts = [THREE - 1, THREE + 5, 0x4200_0000, 0];
        assert_eq!(pack(1, 1, 0, shorts), [0xA0, 0xA1, 0xA2, 0xFFFF_0005]);
        let (hi, lo) = (0xFFFF_0005, 0x7FFF_8001);
        assert_eq!(pack(4, 2, 0, shorts), [0xA0, 0xA1, hi, lo]);
        assert_eq!(pack(4, 2, 1, shorts), [0xA0, hi, lo, 0xA3]);
        assert_eq!(pack(4, 2, 2, shorts), [hi, lo, 0xA2, 0xA3]);
        assert_eq!(pack(4, 2, 3, shorts), [lo, 0xA1, 0xA2, 0xA3]);
        assert_eq!(pack(4, 3, 3, shorts), [0xA0, 0xA1, 0xA2, hi]);
        let halves = [ONE, 0xC000_0000, 0, ONE].map(|b| b); // 1, -2, 0, 1
        assert_eq!(
            pack(5, 2, 2, halves),
            [0x3C00_C000, 0x0000_3C00, 0xA2, 0xA3]
        );
        // What is packed unpacks to itself.
        let v = [THREE + 2, THREE - 1, THREE + 1, ONE | 5];
        let p = pack(6, 2, 0, [v[0], v[1], v[2], THREE | 5]);
        assert_eq!(unpack(6, p), v);
    }

    /// One Newton step of `1 / sqrt(x)` as games write it: `y + y * (0.5 - 0.5 * x * y * y)`.
    #[test]
    fn vnmsubfp128_subtracts_the_product_from_its_destination() {
        let mut ctx = CpuContext::new(std::ptr::null_mut(), std::ptr::null_mut());
        ctx.vr[5] = [0.5f32.to_bits(); 4];
        ctx.vr[12] = [0.125f32.to_bits(); 4]; // 0.5 * x
        ctx.vr[11] = [3.0f32.to_bits(); 4]; // y * y
        let insn = xenrust_ppc::decode(0x14AC_5950); // vnmsubfp128 v5, v12, v11
        assert_eq!(insn.opcode, Opcode::Vnmsubfp128);
        let mem = GuestMemory::new().expect("guest memory");
        assert!(exec_vector(&mut ctx, &mem, insn));
        assert_eq!(ctx.vr_f32(5), [0.5 - 0.125 * 3.0; 4]);
    }
}
