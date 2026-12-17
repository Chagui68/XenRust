use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use xenrust_ppc::{Instruction, Opcode, decode};

use crate::context::CpuContext;
use crate::memory::{GuestMemory, MMIO_END, MMIO_START};
use crate::vmx::exec_vector;

/// When set, `xenrust_exec_fallback` counts executions per instruction kind (`fallback_hits`).
pub static FALLBACK_PROFILE: AtomicBool = AtomicBool::new(false);
const FALLBACK_KINDS: usize = 1 << 17;
static FALLBACK_HITS: [AtomicU64; FALLBACK_KINDS] = [const { AtomicU64::new(0) }; FALLBACK_KINDS];
static FALLBACK_SAMPLE: [AtomicU32; FALLBACK_KINDS] = [const { AtomicU32::new(0) }; FALLBACK_KINDS];

/// `(a raw instruction of the kind, executions)` per profiled fallback kind, most executed first.
pub fn fallback_hits() -> Vec<(u32, u64)> {
    let mut v: Vec<(u32, u64)> = FALLBACK_HITS
        .iter()
        .zip(&FALLBACK_SAMPLE)
        .map(|(n, raw)| (raw.load(Ordering::Relaxed), n.load(Ordering::Relaxed)))
        .filter(|&(_, n)| n > 0)
        .collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1));
    v
}

/// Result of stepping a single PowerPC instruction in the reference interpreter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    /// Continue execution at `next_pc`.
    Continue(u32),
    /// Guest executed a `sc` system call (`lev`, `cia`).
    Syscall { lev: u8, cia: u32 },
    /// Guest hit a trap (`tw`/`twi`/`td`/`tdi`) or unknown opcode.
    Trap { cia: u32, raw: u32 },
}

/// Optional host hooks for MMIO reads/writes (`0x7FC8_0000..0x8000_0000`) and timebase queries.
pub trait InterpreterHooks {
    fn mmio_read32(&mut self, _addr: u32) -> u32 {
        0
    }
    fn mmio_write32(&mut self, _addr: u32, _val: u32) {}
    fn timebase(&self) -> u64 {
        0
    }
}

/// Default no-op hooks for standalone unit tests and differential testing.
#[derive(Default)]
pub struct NoopHooks {
    pub tick: u64,
}

impl InterpreterHooks for NoopHooks {
    fn timebase(&self) -> u64 {
        self.tick
    }
}

/// Builds a 32-bit PowerPC rotate mask covering IBM bits `mb..=me` (wrapping if `mb > me`).
#[inline]
pub const fn ppc_mask32(mb: u8, me: u8) -> u64 {
    let mb = (mb & 31) as u32;
    let me = (me & 31) as u32;
    let start = 0xFFFF_FFFFu32 >> mb;
    let end = 0xFFFF_FFFFu32 << (31 - me);
    let m = if mb <= me { start & end } else { start | end };
    m as u64
}

/// Builds a 64-bit PowerPC rotate mask covering IBM bits `mb..=me`.
#[inline]
pub const fn ppc_mask64(mb: u8, me: u8) -> u64 {
    let mb = (mb & 63) as u32;
    let me = (me & 63) as u32;
    let start = u64::MAX >> mb;
    let end = u64::MAX << (63 - me);
    if mb <= me { start & end } else { start | end }
}

/// Evaluates PowerPC branch condition `(BO, BI)` and updates `CTR` if required.
#[inline]
pub fn eval_branch_condition(ctx: &mut CpuContext, bo: u8, bi: u8) -> bool {
    let ctr_ok = if (bo & 0x04) == 0 {
        ctx.ctr = ctx.ctr.wrapping_sub(1);
        // Only the low 32 bits count, as on the console (Xenia truncates the same way).
        let ctr_zero = ctx.ctr as u32 == 0;
        if (bo & 0x02) != 0 {
            ctr_zero
        } else {
            !ctr_zero
        }
    } else {
        true
    };
    let cond_ok = if (bo & 0x10) == 0 {
        let cr_val = ctx.cr_bit(bi);
        let expect = (bo & 0x08) != 0;
        cr_val == expect
    } else {
        true
    };
    ctr_ok && cond_ok
}

/// Executes a single Xenon PowerPC instruction in the reference interpreter.
pub fn step_instruction(
    ctx: &mut CpuContext,
    mem: &GuestMemory,
    hooks: &mut dyn InterpreterHooks,
    cia: u32,
    raw: u32,
) -> StepOutcome {
    let insn = decode(raw);
    let next_pc = cia.wrapping_add(4);
    ctx.pc = cia;

    if exec_vector(ctx, mem, insn) {
        return StepOutcome::Continue(next_pc);
    }

    let ea_d = |ctx: &CpuContext, insn: Instruction| -> u32 {
        let ra = insn.ra();
        let base = if ra == 0 { 0 } else { ctx.r[usize::from(ra)] };
        base.wrapping_add(insn.simm() as i64 as u64) as u32
    };
    let ea_ds = |ctx: &CpuContext, insn: Instruction| -> u32 {
        let ra = insn.ra();
        let base = if ra == 0 { 0 } else { ctx.r[usize::from(ra)] };
        base.wrapping_add(insn.ds() as i64 as u64) as u32
    };
    let ea_x = |ctx: &CpuContext, insn: Instruction| -> u32 {
        let ra = insn.ra();
        let base = if ra == 0 { 0 } else { ctx.r[usize::from(ra)] };
        base.wrapping_add(ctx.r[usize::from(insn.rb())]) as u32
    };

    match insn.opcode {
        // --- Branches & system calls ---
        Opcode::B => {
            if insn.lk() {
                ctx.lr = u64::from(next_pc);
            }
            if let Some(target) = insn.branch_target(cia) {
                return StepOutcome::Continue(target);
            }
        }
        Opcode::Bc => {
            let taken = eval_branch_condition(ctx, insn.rt(), insn.ra());
            if insn.lk() {
                ctx.lr = u64::from(next_pc);
            }
            if taken && let Some(target) = insn.branch_target(cia) {
                return StepOutcome::Continue(target);
            }
        }
        Opcode::Bclr => {
            let target = (ctx.lr as u32) & !3;
            let taken = eval_branch_condition(ctx, insn.rt(), insn.ra());
            if insn.lk() {
                ctx.lr = u64::from(next_pc);
            }
            if taken {
                return StepOutcome::Continue(target);
            }
        }
        Opcode::Bcctr => {
            let target = (ctx.ctr as u32) & !3;
            let cond_ok = if (insn.rt() & 0x10) == 0 {
                ctx.cr_bit(insn.ra()) == ((insn.rt() & 0x08) != 0)
            } else {
                true
            };
            if insn.lk() {
                ctx.lr = u64::from(next_pc);
            }
            if cond_ok {
                return StepOutcome::Continue(target);
            }
        }
        Opcode::Sc => {
            return StepOutcome::Syscall {
                lev: insn.sc_lev(),
                cia,
            };
        }
        Opcode::Twi | Opcode::Tdi | Opcode::Tw | Opcode::Td => {
            if eval_trap(ctx, insn) {
                return StepOutcome::Trap { cia, raw };
            }
        }

        // --- CR, SPR, Sync, Cache ---
        Opcode::Mcrf => {
            let v = ctx.cr_field(insn.crfs());
            ctx.set_cr_field(insn.crfd(), v);
        }
        Opcode::Crnor
        | Opcode::Crandc
        | Opcode::Crxor
        | Opcode::Crnand
        | Opcode::Crand
        | Opcode::Creqv
        | Opcode::Crorc
        | Opcode::Cror => {
            let a = ctx.cr_bit(insn.ra());
            let b = ctx.cr_bit(insn.rb());
            let r = match insn.opcode {
                Opcode::Crnor => !(a || b),
                Opcode::Crandc => a && !b,
                Opcode::Crxor => a ^ b,
                Opcode::Crnand => !(a && b),
                Opcode::Crand => a && b,
                Opcode::Creqv => !(a ^ b),
                Opcode::Crorc => a || !b,
                Opcode::Cror => a || b,
                _ => false,
            };
            ctx.set_cr_bit(insn.rt(), r);
        }
        Opcode::Mfcr => {
            ctx.r[usize::from(insn.rt())] = u64::from(ctx.cr);
        }
        Opcode::Mtcrf => {
            let crm = insn.crm();
            let val = ctx.r[usize::from(insn.rt())] as u32;
            let mut mask = 0u32;
            for i in 0..8 {
                if ((crm >> (7 - i)) & 1) != 0 {
                    mask |= 0xFu32 << ((7 - i) * 4);
                }
            }
            ctx.cr = (ctx.cr & !mask) | (val & mask);
        }
        Opcode::Mcrxr => {
            let top = ((ctx.xer >> 28) & 0xF) as u8;
            ctx.set_cr_field(insn.crfd(), top);
            ctx.xer &= 0x0FFF_FFFF;
        }
        Opcode::Mfspr => {
            let val = match insn.spr() {
                1 => u64::from(ctx.xer),
                8 => ctx.lr,
                9 => ctx.ctr,
                268 => hooks.timebase(),
                269 => hooks.timebase() >> 32,
                _ => 0,
            };
            ctx.r[usize::from(insn.rt())] = val;
        }
        Opcode::Mtspr => {
            let val = ctx.r[usize::from(insn.rt())];
            match insn.spr() {
                1 => ctx.xer = val as u32,
                8 => ctx.lr = val,
                9 => ctx.ctr = val,
                _ => {}
            }
        }
        Opcode::Mftb => {
            let tb = hooks.timebase();
            let val = if insn.spr() == 269 { tb >> 32 } else { tb };
            ctx.r[usize::from(insn.rt())] = val;
        }
        Opcode::Mfmsr => ctx.r[usize::from(insn.rt())] = 0,
        Opcode::Mtmsr
        | Opcode::Mtmsrd
        | Opcode::Isync
        | Opcode::Sync
        | Opcode::Eieio
        | Opcode::Dcbf
        | Opcode::Dcbst
        | Opcode::Dcbt
        | Opcode::Dcbtst
        | Opcode::Dcbi
        | Opcode::Icbi => {}
        Opcode::Dcbz | Opcode::Dcbz128 => {
            // As Xenia: dcbz clears 32 bytes, dcbz128 the whole 128-byte cache line.
            let size = if insn.opcode == Opcode::Dcbz { 32 } else { 128 };
            let ea = ea_x(ctx, insn) & !(size - 1);
            let _ = mem.write_bytes(ea, &[0u8; 128][..size as usize]);
        }

        // --- Integer immediate & compare ---
        Opcode::Addi => {
            let ra = insn.ra();
            let base = if ra == 0 { 0 } else { ctx.r[usize::from(ra)] };
            ctx.r[usize::from(insn.rt())] = base.wrapping_add(insn.simm() as i64 as u64);
        }
        Opcode::Addis => {
            let ra = insn.ra();
            let base = if ra == 0 { 0 } else { ctx.r[usize::from(ra)] };
            let imm = (i64::from(insn.simm()) << 16) as u64;
            ctx.r[usize::from(insn.rt())] = base.wrapping_add(imm);
        }
        Opcode::Addic | Opcode::AddicDot => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = insn.simm() as i64 as u64;
            let res = a.wrapping_add(b);
            let (_, carry) = (a as u32).overflowing_add(b as u32);
            ctx.r[usize::from(insn.rt())] = res;
            ctx.set_xer_ca(carry);
            if insn.opcode == Opcode::AddicDot {
                ctx.update_cr0(res);
            }
        }
        Opcode::Subfic => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = insn.simm() as i64 as u64;
            let res = (!a).wrapping_add(b).wrapping_add(1);
            let (s1, c1) = (!(a as u32)).overflowing_add(b as u32);
            let (_, c2) = s1.overflowing_add(1);
            ctx.r[usize::from(insn.rt())] = res;
            ctx.set_xer_ca(c1 || c2);
        }
        Opcode::Mulli => {
            let a = ctx.r[usize::from(insn.ra())] as i64;
            let b = i64::from(insn.simm());
            ctx.r[usize::from(insn.rt())] = a.wrapping_mul(b) as u64;
        }
        Opcode::Cmpi => {
            let a = ctx.r[usize::from(insn.ra())];
            let a_s = if insn.cmp_l() {
                a as i64
            } else {
                i64::from(a as i32)
            };
            ctx.set_cr_signed(insn.crfd(), a_s, i64::from(insn.simm()));
        }
        Opcode::Cmpli => {
            let a = ctx.r[usize::from(insn.ra())];
            let a_u = if insn.cmp_l() { a } else { u64::from(a as u32) };
            ctx.set_cr_unsigned(insn.crfd(), a_u, u64::from(insn.uimm()));
        }
        Opcode::Cmp => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = ctx.r[usize::from(insn.rb())];
            let (a_s, b_s) = if insn.cmp_l() {
                (a as i64, b as i64)
            } else {
                (i64::from(a as i32), i64::from(b as i32))
            };
            ctx.set_cr_signed(insn.crfd(), a_s, b_s);
        }
        Opcode::Cmpl => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = ctx.r[usize::from(insn.rb())];
            let (a_u, b_u) = if insn.cmp_l() {
                (a, b)
            } else {
                (u64::from(a as u32), u64::from(b as u32))
            };
            ctx.set_cr_unsigned(insn.crfd(), a_u, b_u);
        }
        Opcode::Ori => {
            let res = ctx.r[usize::from(insn.rt())] | u64::from(insn.uimm());
            ctx.r[usize::from(insn.ra())] = res;
        }
        Opcode::Oris => {
            let res = ctx.r[usize::from(insn.rt())] | (u64::from(insn.uimm()) << 16);
            ctx.r[usize::from(insn.ra())] = res;
        }
        Opcode::Xori => {
            let res = ctx.r[usize::from(insn.rt())] ^ u64::from(insn.uimm());
            ctx.r[usize::from(insn.ra())] = res;
        }
        Opcode::Xoris => {
            let res = ctx.r[usize::from(insn.rt())] ^ (u64::from(insn.uimm()) << 16);
            ctx.r[usize::from(insn.ra())] = res;
        }
        Opcode::AndiDot => {
            let res = ctx.r[usize::from(insn.rt())] & u64::from(insn.uimm());
            ctx.r[usize::from(insn.ra())] = res;
            ctx.update_cr0(res);
        }
        Opcode::AndisDot => {
            let res = ctx.r[usize::from(insn.rt())] & (u64::from(insn.uimm()) << 16);
            ctx.r[usize::from(insn.ra())] = res;
            ctx.update_cr0(res);
        }

        // --- Integer XO arithmetic ---
        Opcode::Add => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = ctx.r[usize::from(insn.rb())];
            let (res, ov) = (a as i64).overflowing_add(b as i64);
            ctx.r[usize::from(insn.rt())] = res as u64;
            if insn.oe() {
                ctx.set_xer_ov(ov);
            }
            if insn.rc() {
                ctx.update_cr0(res as u64);
            }
        }
        Opcode::Addc => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = ctx.r[usize::from(insn.rb())];
            let res = a.wrapping_add(b);
            let (_, carry) = (a as u32).overflowing_add(b as u32);
            ctx.r[usize::from(insn.rt())] = res;
            ctx.set_xer_ca(carry);
            if insn.oe() {
                ctx.set_xer_ov((a as i32).overflowing_add(b as i32).1);
            }
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Adde | Opcode::Addze | Opcode::Addme => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = match insn.opcode {
                Opcode::Adde => ctx.r[usize::from(insn.rb())],
                Opcode::Addze => 0,
                _ => u64::MAX,
            };
            let c = u64::from(ctx.xer_ca());
            let res = a.wrapping_add(b).wrapping_add(c);
            let (s1, c1) = (a as u32).overflowing_add(b as u32);
            let (_, c2) = s1.overflowing_add(c as u32);
            ctx.r[usize::from(insn.rt())] = res;
            ctx.set_xer_ca(c1 || c2);
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Subf => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = ctx.r[usize::from(insn.rb())];
            let (res, ov) = (b as i64).overflowing_sub(a as i64);
            ctx.r[usize::from(insn.rt())] = res as u64;
            if insn.oe() {
                ctx.set_xer_ov(ov);
            }
            if insn.rc() {
                ctx.update_cr0(res as u64);
            }
        }
        Opcode::Subfc => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = ctx.r[usize::from(insn.rb())];
            let res = (!a).wrapping_add(b).wrapping_add(1);
            let (s1, c1) = (!(a as u32)).overflowing_add(b as u32);
            let (_, c2) = s1.overflowing_add(1);
            ctx.r[usize::from(insn.rt())] = res;
            ctx.set_xer_ca(c1 || c2);
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Subfe | Opcode::Subfze | Opcode::Subfme => {
            let a = !ctx.r[usize::from(insn.ra())];
            let b = match insn.opcode {
                Opcode::Subfe => ctx.r[usize::from(insn.rb())],
                Opcode::Subfze => 0,
                _ => u64::MAX,
            };
            let c = u64::from(ctx.xer_ca());
            let res = a.wrapping_add(b).wrapping_add(c);
            let (s1, c1) = (a as u32).overflowing_add(b as u32);
            let (_, c2) = s1.overflowing_add(c as u32);
            ctx.r[usize::from(insn.rt())] = res;
            ctx.set_xer_ca(c1 || c2);
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Neg => {
            let a = ctx.r[usize::from(insn.ra())] as i64;
            let (res, ov) = a.overflowing_neg();
            ctx.r[usize::from(insn.rt())] = res as u64;
            if insn.oe() {
                ctx.set_xer_ov(ov);
            }
            if insn.rc() {
                ctx.update_cr0(res as u64);
            }
        }
        Opcode::Mullw => {
            let a = i64::from(ctx.r[usize::from(insn.ra())] as i32);
            let b = i64::from(ctx.r[usize::from(insn.rb())] as i32);
            let res = a.wrapping_mul(b) as u64;
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Mulhw => {
            let a = i64::from(ctx.r[usize::from(insn.ra())] as i32);
            let b = i64::from(ctx.r[usize::from(insn.rb())] as i32);
            let res = u64::from(((a.wrapping_mul(b)) >> 32) as u32);
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Mulhwu => {
            let a = u64::from(ctx.r[usize::from(insn.ra())] as u32);
            let b = u64::from(ctx.r[usize::from(insn.rb())] as u32);
            let res = (a.wrapping_mul(b)) >> 32;
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Mulld => {
            let a = ctx.r[usize::from(insn.ra())] as i64;
            let b = ctx.r[usize::from(insn.rb())] as i64;
            let res = a.wrapping_mul(b) as u64;
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Mulhd => {
            let a = i128::from(ctx.r[usize::from(insn.ra())] as i64);
            let b = i128::from(ctx.r[usize::from(insn.rb())] as i64);
            let res = ((a * b) >> 64) as u64;
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Mulhdu => {
            let a = u128::from(ctx.r[usize::from(insn.ra())]);
            let b = u128::from(ctx.r[usize::from(insn.rb())]);
            let res = ((a * b) >> 64) as u64;
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Divw => {
            let a = ctx.r[usize::from(insn.ra())] as i32;
            let b = ctx.r[usize::from(insn.rb())] as i32;
            let res = if b == 0 || (a == i32::MIN && b == -1) {
                0u64
            } else {
                u64::from((a / b) as u32)
            };
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Divwu => {
            let a = ctx.r[usize::from(insn.ra())] as u32;
            let b = ctx.r[usize::from(insn.rb())] as u32;
            let res = u64::from(a.checked_div(b).unwrap_or(0));
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Divd => {
            let a = ctx.r[usize::from(insn.ra())] as i64;
            let b = ctx.r[usize::from(insn.rb())] as i64;
            let res = if b == 0 || (a == i64::MIN && b == -1) {
                0
            } else {
                (a / b) as u64
            };
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Divdu => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = ctx.r[usize::from(insn.rb())];
            let res = a.checked_div(b).unwrap_or(0);
            ctx.r[usize::from(insn.rt())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }

        // --- Logical, sign-extend, bit count, shifts & rotates ---
        Opcode::And
        | Opcode::Andc
        | Opcode::Or
        | Opcode::Orc
        | Opcode::Xor
        | Opcode::Nand
        | Opcode::Nor
        | Opcode::Eqv => {
            let s = ctx.r[usize::from(insn.rt())];
            let b = ctx.r[usize::from(insn.rb())];
            let res = match insn.opcode {
                Opcode::And => s & b,
                Opcode::Andc => s & !b,
                Opcode::Or => s | b,
                Opcode::Orc => s | !b,
                Opcode::Xor => s ^ b,
                Opcode::Nand => !(s & b),
                Opcode::Nor => !(s | b),
                Opcode::Eqv => !(s ^ b),
                _ => 0,
            };
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Extsb => {
            let res = i64::from(ctx.r[usize::from(insn.rt())] as i8) as u64;
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Extsh => {
            let res = i64::from(ctx.r[usize::from(insn.rt())] as i16) as u64;
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Extsw => {
            let res = i64::from(ctx.r[usize::from(insn.rt())] as i32) as u64;
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Cntlzw => {
            let res = u64::from((ctx.r[usize::from(insn.rt())] as u32).leading_zeros());
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Cntlzd => {
            let res = u64::from(ctx.r[usize::from(insn.rt())].leading_zeros());
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Slw => {
            let s = ctx.r[usize::from(insn.rt())] as u32;
            let sh = (ctx.r[usize::from(insn.rb())] & 0x3F) as u32;
            let res = if sh < 32 { u64::from(s << sh) } else { 0 };
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Srw => {
            let s = ctx.r[usize::from(insn.rt())] as u32;
            let sh = (ctx.r[usize::from(insn.rb())] & 0x3F) as u32;
            let res = if sh < 32 { u64::from(s >> sh) } else { 0 };
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Sraw | Opcode::Srawi => {
            let s = ctx.r[usize::from(insn.rt())] as i32;
            let sh = if insn.opcode == Opcode::Srawi {
                u32::from(insn.rb())
            } else {
                (ctx.r[usize::from(insn.rb())] & 0x3F) as u32
            };
            let (res_i32, ca) = if sh == 0 {
                (s, false)
            } else if sh < 32 {
                let r = s >> sh;
                let lost = (s as u32) & ((1u32 << sh) - 1);
                (r, s < 0 && lost != 0)
            } else {
                (if s < 0 { -1 } else { 0 }, s < 0)
            };
            let res = i64::from(res_i32) as u64;
            ctx.r[usize::from(insn.ra())] = res;
            ctx.set_xer_ca(ca);
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Sld => {
            let s = ctx.r[usize::from(insn.rt())];
            let sh = (ctx.r[usize::from(insn.rb())] & 0x7F) as u32;
            let res = if sh < 64 { s << sh } else { 0 };
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Srd => {
            let s = ctx.r[usize::from(insn.rt())];
            let sh = (ctx.r[usize::from(insn.rb())] & 0x7F) as u32;
            let res = if sh < 64 { s >> sh } else { 0 };
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Srad | Opcode::Sradi => {
            let s = ctx.r[usize::from(insn.rt())] as i64;
            let sh = if insn.opcode == Opcode::Sradi {
                u32::from(insn.sh64())
            } else {
                (ctx.r[usize::from(insn.rb())] & 0x7F) as u32
            };
            let (res_i64, ca) = if sh == 0 {
                (s, false)
            } else if sh < 64 {
                let r = s >> sh;
                let lost = (s as u64) & ((1u64 << sh) - 1);
                (r, s < 0 && lost != 0)
            } else {
                (if s < 0 { -1 } else { 0 }, s < 0)
            };
            let res = res_i64 as u64;
            ctx.r[usize::from(insn.ra())] = res;
            ctx.set_xer_ca(ca);
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Rlwimi => {
            let s = ctx.r[usize::from(insn.rt())] as u32;
            let rot = u64::from(s.rotate_left(u32::from(insn.rb())));
            let rot_dup = rot | (rot << 32);
            let mask = ppc_mask32(insn.fc(), insn.me());
            let old = ctx.r[usize::from(insn.ra())];
            let res = (rot_dup & mask) | (old & !mask);
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Rlwinm | Opcode::Rlwnm => {
            let s = ctx.r[usize::from(insn.rt())] as u32;
            let sh = if insn.opcode == Opcode::Rlwinm {
                u32::from(insn.rb())
            } else {
                (ctx.r[usize::from(insn.rb())] & 31) as u32
            };
            let rot = u64::from(s.rotate_left(sh));
            let res = rot & ppc_mask32(insn.fc(), insn.me());
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Rldicl | Opcode::Rldcl => {
            let s = ctx.r[usize::from(insn.rt())];
            let sh = if insn.opcode == Opcode::Rldicl {
                u32::from(insn.sh64())
            } else {
                (ctx.r[usize::from(insn.rb())] & 63) as u32
            };
            let res = s.rotate_left(sh) & ppc_mask64(insn.mb64(), 63);
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Rldicr | Opcode::Rldcr => {
            let s = ctx.r[usize::from(insn.rt())];
            let sh = if insn.opcode == Opcode::Rldicr {
                u32::from(insn.sh64())
            } else {
                (ctx.r[usize::from(insn.rb())] & 63) as u32
            };
            let res = s.rotate_left(sh) & ppc_mask64(0, insn.mb64());
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Rldic => {
            let s = ctx.r[usize::from(insn.rt())];
            let sh = insn.sh64();
            let mb = insn.mb64();
            let me = 63u8.saturating_sub(sh);
            let res = s.rotate_left(u32::from(sh)) & ppc_mask64(mb, me);
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }
        Opcode::Rldimi => {
            let s = ctx.r[usize::from(insn.rt())];
            let sh = insn.sh64();
            let mb = insn.mb64();
            let me = 63u8.saturating_sub(sh);
            let mask = ppc_mask64(mb, me);
            let old = ctx.r[usize::from(insn.ra())];
            let res = (s.rotate_left(u32::from(sh)) & mask) | (old & !mask);
            ctx.r[usize::from(insn.ra())] = res;
            if insn.rc() {
                ctx.update_cr0(res);
            }
        }

        // --- Integer loads & stores ---
        Opcode::Lbz | Opcode::Lbzu | Opcode::Lbzx | Opcode::Lbzux => {
            let ea = if matches!(insn.opcode, Opcode::Lbz | Opcode::Lbzu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            ctx.r[usize::from(insn.rt())] = u64::from(mem.read_u8(ea));
            if matches!(insn.opcode, Opcode::Lbzu | Opcode::Lbzux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Lhz | Opcode::Lhzu | Opcode::Lhzx | Opcode::Lhzux => {
            let ea = if matches!(insn.opcode, Opcode::Lhz | Opcode::Lhzu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            ctx.r[usize::from(insn.rt())] = u64::from(mem.read_be_u16(ea));
            if matches!(insn.opcode, Opcode::Lhzu | Opcode::Lhzux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Lha | Opcode::Lhau | Opcode::Lhax | Opcode::Lhaux => {
            let ea = if matches!(insn.opcode, Opcode::Lha | Opcode::Lhau) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            ctx.r[usize::from(insn.rt())] = i64::from(mem.read_be_u16(ea) as i16) as u64;
            if matches!(insn.opcode, Opcode::Lhau | Opcode::Lhaux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Lwz | Opcode::Lwzu | Opcode::Lwzx | Opcode::Lwzux => {
            let ea = if matches!(insn.opcode, Opcode::Lwz | Opcode::Lwzu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            let v = if (MMIO_START..MMIO_END).contains(&ea) {
                hooks.mmio_read32(ea)
            } else {
                mem.read_be_u32(ea)
            };
            ctx.r[usize::from(insn.rt())] = u64::from(v);
            if matches!(insn.opcode, Opcode::Lwzu | Opcode::Lwzux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Lwa | Opcode::Lwax | Opcode::Lwaux => {
            let ea = if insn.opcode == Opcode::Lwa {
                ea_ds(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            ctx.r[usize::from(insn.rt())] = i64::from(mem.read_be_u32(ea) as i32) as u64;
            if insn.opcode == Opcode::Lwaux {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Ld | Opcode::Ldu | Opcode::Ldx | Opcode::Ldux => {
            let ea = if matches!(insn.opcode, Opcode::Ld | Opcode::Ldu) {
                ea_ds(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            ctx.r[usize::from(insn.rt())] = mem.read_be_u64(ea);
            if matches!(insn.opcode, Opcode::Ldu | Opcode::Ldux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Lhbrx => {
            let ea = ea_x(ctx, insn);
            ctx.r[usize::from(insn.rt())] = u64::from(mem.read_le_u16(ea));
        }
        Opcode::Lwbrx => {
            let ea = ea_x(ctx, insn);
            let v = if (MMIO_START..MMIO_END).contains(&ea) {
                hooks.mmio_read32(ea).swap_bytes()
            } else {
                mem.read_le_u32(ea)
            };
            ctx.r[usize::from(insn.rt())] = u64::from(v);
        }
        Opcode::Ldbrx => {
            let ea = ea_x(ctx, insn);
            ctx.r[usize::from(insn.rt())] = mem.read_le_u64(ea);
        }
        Opcode::Lwarx => {
            let ea = ea_x(ctx, insn) & !3;
            let v = u64::from(mem.atomic_load_be_u32(ea));
            ctx.r[usize::from(insn.rt())] = v;
            ctx.reserve_addr = u64::from(ea);
            ctx.reserve_val = v;
            ctx.reserve_valid = 1;
        }
        Opcode::Ldarx => {
            let ea = ea_x(ctx, insn) & !7;
            let v = mem.atomic_load_be_u64(ea);
            ctx.r[usize::from(insn.rt())] = v;
            ctx.reserve_addr = u64::from(ea);
            ctx.reserve_val = v;
            ctx.reserve_valid = 1;
        }
        Opcode::Lmw => {
            let mut ea = ea_d(ctx, insn);
            for r in insn.rt()..32 {
                ctx.r[usize::from(r)] = u64::from(mem.read_be_u32(ea));
                ea = ea.wrapping_add(4);
            }
        }
        Opcode::Stb | Opcode::Stbu | Opcode::Stbx | Opcode::Stbux => {
            let ea = if matches!(insn.opcode, Opcode::Stb | Opcode::Stbu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            mem.write_u8(ea, ctx.r[usize::from(insn.rt())] as u8);
            if matches!(insn.opcode, Opcode::Stbu | Opcode::Stbux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Sth | Opcode::Sthu | Opcode::Sthx | Opcode::Sthux => {
            let ea = if matches!(insn.opcode, Opcode::Sth | Opcode::Sthu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            mem.write_be_u16(ea, ctx.r[usize::from(insn.rt())] as u16);
            if matches!(insn.opcode, Opcode::Sthu | Opcode::Sthux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Stw | Opcode::Stwu | Opcode::Stwx | Opcode::Stwux => {
            let ea = if matches!(insn.opcode, Opcode::Stw | Opcode::Stwu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            let v = ctx.r[usize::from(insn.rt())] as u32;
            if (MMIO_START..MMIO_END).contains(&ea) {
                hooks.mmio_write32(ea, v);
            } else {
                mem.write_be_u32(ea, v);
            }
            if matches!(insn.opcode, Opcode::Stwu | Opcode::Stwux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Std | Opcode::Stdu | Opcode::Stdx | Opcode::Stdux => {
            let ea = if matches!(insn.opcode, Opcode::Std | Opcode::Stdu) {
                ea_ds(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            mem.write_be_u64(ea, ctx.r[usize::from(insn.rt())]);
            if matches!(insn.opcode, Opcode::Stdu | Opcode::Stdux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Sthbrx => {
            let ea = ea_x(ctx, insn);
            mem.write_le_u16(ea, ctx.r[usize::from(insn.rt())] as u16);
        }
        Opcode::Stwbrx => {
            let ea = ea_x(ctx, insn);
            let v = ctx.r[usize::from(insn.rt())] as u32;
            if (MMIO_START..MMIO_END).contains(&ea) {
                hooks.mmio_write32(ea, v.swap_bytes());
            } else {
                mem.write_le_u32(ea, v);
            }
        }
        Opcode::Stdbrx => {
            let ea = ea_x(ctx, insn);
            mem.write_le_u64(ea, ctx.r[usize::from(insn.rt())]);
        }
        Opcode::StwcxDot => {
            let ea = ea_x(ctx, insn) & !3;
            let success = ctx.reserve_valid != 0
                && ctx.reserve_addr == u64::from(ea)
                && mem.atomic_cas_be_u32(
                    ea,
                    ctx.reserve_val as u32,
                    ctx.r[usize::from(insn.rt())] as u32,
                );
            ctx.reserve_valid = 0;
            let mut cr0 = if success { 0b0010 } else { 0 };
            if ctx.xer_so() {
                cr0 |= 1;
            }
            ctx.set_cr_field(0, cr0);
        }
        Opcode::StdcxDot => {
            let ea = ea_x(ctx, insn) & !7;
            let success = ctx.reserve_valid != 0
                && ctx.reserve_addr == u64::from(ea)
                && mem.atomic_cas_be_u64(ea, ctx.reserve_val, ctx.r[usize::from(insn.rt())]);
            ctx.reserve_valid = 0;
            let mut cr0 = if success { 0b0010 } else { 0 };
            if ctx.xer_so() {
                cr0 |= 1;
            }
            ctx.set_cr_field(0, cr0);
        }
        Opcode::Stmw => {
            let mut ea = ea_d(ctx, insn);
            for r in insn.rt()..32 {
                mem.write_be_u32(ea, ctx.r[usize::from(r)] as u32);
                ea = ea.wrapping_add(4);
            }
        }
        Opcode::Lswi | Opcode::Lswx | Opcode::Stswi | Opcode::Stswx => {
            // Rare string load/store instructions; no-op fallback if ever encountered.
        }

        // --- Floating-point loads & stores ---
        Opcode::Lfs | Opcode::Lfsu | Opcode::Lfsx | Opcode::Lfsux => {
            let ea = if matches!(insn.opcode, Opcode::Lfs | Opcode::Lfsu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            ctx.f[usize::from(insn.rt())] = f64::from(f32::from_bits(mem.read_be_u32(ea)));
            if matches!(insn.opcode, Opcode::Lfsu | Opcode::Lfsux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Lfd | Opcode::Lfdu | Opcode::Lfdx | Opcode::Lfdux => {
            let ea = if matches!(insn.opcode, Opcode::Lfd | Opcode::Lfdu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            ctx.f[usize::from(insn.rt())] = f64::from_bits(mem.read_be_u64(ea));
            if matches!(insn.opcode, Opcode::Lfdu | Opcode::Lfdux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Stfs | Opcode::Stfsu | Opcode::Stfsx | Opcode::Stfsux => {
            let ea = if matches!(insn.opcode, Opcode::Stfs | Opcode::Stfsu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            let v = (ctx.f[usize::from(insn.rt())] as f32).to_bits();
            mem.write_be_u32(ea, v);
            if matches!(insn.opcode, Opcode::Stfsu | Opcode::Stfsux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Stfd | Opcode::Stfdu | Opcode::Stfdx | Opcode::Stfdux => {
            let ea = if matches!(insn.opcode, Opcode::Stfd | Opcode::Stfdu) {
                ea_d(ctx, insn)
            } else {
                ea_x(ctx, insn)
            };
            mem.write_be_u64(ea, ctx.f[usize::from(insn.rt())].to_bits());
            if matches!(insn.opcode, Opcode::Stfdu | Opcode::Stfdux) {
                ctx.r[usize::from(insn.ra())] = u64::from(ea);
            }
        }
        Opcode::Stfiwx => {
            let ea = ea_x(ctx, insn);
            let low = ctx.f[usize::from(insn.rt())].to_bits() as u32;
            mem.write_be_u32(ea, low);
        }

        // --- Floating-point arithmetic ---
        Opcode::Fadds | Opcode::Fadd => {
            let a = ctx.f[usize::from(insn.ra())];
            let b = ctx.f[usize::from(insn.rb())];
            let r = if insn.opcode == Opcode::Fadds {
                f64::from((a + b) as f32)
            } else {
                a + b
            };
            ctx.f[usize::from(insn.rt())] = r;
        }
        Opcode::Fsubs | Opcode::Fsub => {
            let a = ctx.f[usize::from(insn.ra())];
            let b = ctx.f[usize::from(insn.rb())];
            let r = if insn.opcode == Opcode::Fsubs {
                f64::from((a - b) as f32)
            } else {
                a - b
            };
            ctx.f[usize::from(insn.rt())] = r;
        }
        Opcode::Fmuls | Opcode::Fmul => {
            let a = ctx.f[usize::from(insn.ra())];
            let c = ctx.f[usize::from(insn.fc())];
            let r = if insn.opcode == Opcode::Fmuls {
                f64::from((a * c) as f32)
            } else {
                a * c
            };
            ctx.f[usize::from(insn.rt())] = r;
        }
        Opcode::Fdivs | Opcode::Fdiv => {
            let a = ctx.f[usize::from(insn.ra())];
            let b = ctx.f[usize::from(insn.rb())];
            let r = if insn.opcode == Opcode::Fdivs {
                f64::from((a / b) as f32)
            } else {
                a / b
            };
            ctx.f[usize::from(insn.rt())] = r;
        }
        Opcode::Fsqrts | Opcode::Fsqrt => {
            let b = ctx.f[usize::from(insn.rb())];
            let r = if insn.opcode == Opcode::Fsqrts {
                f64::from(b.sqrt() as f32)
            } else {
                b.sqrt()
            };
            ctx.f[usize::from(insn.rt())] = r;
        }
        Opcode::Fres => {
            let b = ctx.f[usize::from(insn.rb())];
            ctx.f[usize::from(insn.rt())] = f64::from((1.0 / b) as f32);
        }
        Opcode::Frsqrte => {
            let b = ctx.f[usize::from(insn.rb())];
            ctx.f[usize::from(insn.rt())] = 1.0 / b.sqrt();
        }
        Opcode::Fmadds | Opcode::Fmadd => {
            let a = ctx.f[usize::from(insn.ra())];
            let b = ctx.f[usize::from(insn.rb())];
            let c = ctx.f[usize::from(insn.fc())];
            let r = a.mul_add(c, b);
            ctx.f[usize::from(insn.rt())] = if insn.opcode == Opcode::Fmadds {
                f64::from(r as f32)
            } else {
                r
            };
        }
        Opcode::Fmsubs | Opcode::Fmsub => {
            let a = ctx.f[usize::from(insn.ra())];
            let b = ctx.f[usize::from(insn.rb())];
            let c = ctx.f[usize::from(insn.fc())];
            let r = a.mul_add(c, -b);
            ctx.f[usize::from(insn.rt())] = if insn.opcode == Opcode::Fmsubs {
                f64::from(r as f32)
            } else {
                r
            };
        }
        Opcode::Fnmadds | Opcode::Fnmadd => {
            let a = ctx.f[usize::from(insn.ra())];
            let b = ctx.f[usize::from(insn.rb())];
            let c = ctx.f[usize::from(insn.fc())];
            let r = -a.mul_add(c, b);
            ctx.f[usize::from(insn.rt())] = if insn.opcode == Opcode::Fnmadds {
                f64::from(r as f32)
            } else {
                r
            };
        }
        Opcode::Fnmsubs | Opcode::Fnmsub => {
            let a = ctx.f[usize::from(insn.ra())];
            let b = ctx.f[usize::from(insn.rb())];
            let c = ctx.f[usize::from(insn.fc())];
            let r = -a.mul_add(c, -b);
            ctx.f[usize::from(insn.rt())] = if insn.opcode == Opcode::Fnmsubs {
                f64::from(r as f32)
            } else {
                r
            };
        }
        Opcode::Fsel => {
            let a = ctx.f[usize::from(insn.ra())];
            let b = ctx.f[usize::from(insn.rb())];
            let c = ctx.f[usize::from(insn.fc())];
            ctx.f[usize::from(insn.rt())] = if a >= 0.0 { c } else { b };
        }
        Opcode::Frsp => {
            ctx.f[usize::from(insn.rt())] = f64::from(ctx.f[usize::from(insn.rb())] as f32);
        }
        Opcode::Fneg => {
            ctx.f[usize::from(insn.rt())] = -ctx.f[usize::from(insn.rb())];
        }
        Opcode::Fabs => {
            ctx.f[usize::from(insn.rt())] = ctx.f[usize::from(insn.rb())].abs();
        }
        Opcode::Fnabs => {
            ctx.f[usize::from(insn.rt())] = -ctx.f[usize::from(insn.rb())].abs();
        }
        Opcode::Fmr => {
            ctx.f[usize::from(insn.rt())] = ctx.f[usize::from(insn.rb())];
        }
        Opcode::Fcmpu | Opcode::Fcmpo => {
            let a = ctx.f[usize::from(insn.ra())];
            let b = ctx.f[usize::from(insn.rb())];
            ctx.set_cr_float(insn.crfd(), a, b);
        }
        Opcode::Fctiw | Opcode::Fctiwz => {
            let b = ctx.f[usize::from(insn.rb())];
            let iv = if b.is_nan() {
                i32::MIN
            } else if insn.opcode == Opcode::Fctiwz {
                b.trunc().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
            } else {
                b.round_ties_even()
                    .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
            };
            ctx.f[usize::from(insn.rt())] = f64::from_bits(u64::from(iv as u32));
        }
        Opcode::Fctid | Opcode::Fctidz => {
            let b = ctx.f[usize::from(insn.rb())];
            let iv = if b.is_nan() {
                i64::MIN
            } else if insn.opcode == Opcode::Fctidz {
                b.trunc() as i64
            } else {
                b.round_ties_even() as i64
            };
            ctx.f[usize::from(insn.rt())] = f64::from_bits(iv as u64);
        }
        Opcode::Fcfid => {
            let raw_i = ctx.f[usize::from(insn.rb())].to_bits() as i64;
            ctx.f[usize::from(insn.rt())] = raw_i as f64;
        }
        Opcode::Mffs => {
            ctx.f[usize::from(insn.rt())] = f64::from_bits(u64::from(ctx.fpscr));
        }
        Opcode::Mtfsf => {
            let fm = insn.fm();
            let val = ctx.f[usize::from(insn.rb())].to_bits() as u32;
            let mut mask = 0u32;
            for i in 0..8 {
                if ((fm >> (7 - i)) & 1) != 0 {
                    mask |= 0xFu32 << ((7 - i) * 4);
                }
            }
            set_fpscr(ctx, (ctx.fpscr & !mask) | (val & mask));
        }
        Opcode::Mtfsfi => {
            let field = insn.crfd();
            let imm = (insn.rb() >> 1) & 0xF;
            let shift = (7 - field) * 4;
            set_fpscr(
                ctx,
                (ctx.fpscr & !(0xFu32 << shift)) | (u32::from(imm) << shift),
            );
        }
        Opcode::Mtfsb0 => {
            set_fpscr(ctx, ctx.fpscr & !(1u32 << (31 - insn.rt())));
        }
        Opcode::Mtfsb1 => {
            set_fpscr(ctx, ctx.fpscr | 1u32 << (31 - insn.rt()));
        }
        Opcode::Mcrfs => {
            let shift = (7 - insn.crfs()) * 4;
            let bits = ((ctx.fpscr >> shift) & 0xF) as u8;
            ctx.set_cr_field(insn.crfd(), bits);
        }

        Opcode::Unknown => return StepOutcome::Trap { cia, raw },
        _ => return StepOutcome::Trap { cia, raw },
    }

    StepOutcome::Continue(next_pc)
}

/// Writes FPSCR and gives this host thread its rounding mode (RN, bits 0-1), so the recompiled
/// and interpreted float arithmetic round as the guest asked.
fn set_fpscr(ctx: &mut CpuContext, v: u32) {
    ctx.fpscr = v;
    // RN: nearest, zero, +inf, -inf. MXCSR bits 13-14: nearest, -inf, +inf, zero.
    let rc = [0u32, 3, 2, 1][(v & 3) as usize] << 13;
    let mut mxcsr = 0u32;
    // SAFETY: only MXCSR's rounding control changes, and the guest puts it back itself, as it
    // must on the console; host code in between only does arithmetic that any mode serves.
    unsafe {
        std::arch::asm!("stmxcsr [{}]", in(reg) &mut mxcsr, options(nostack, preserves_flags));
        mxcsr = mxcsr & !(3 << 13) | rc;
        std::arch::asm!("ldmxcsr [{}]", in(reg) &mxcsr, options(nostack, preserves_flags));
    }
}

fn eval_trap(ctx: &CpuContext, insn: Instruction) -> bool {
    let to = insn.rt();
    if to == 0 {
        return false;
    }
    let (a_s, b_s, a_u, b_u) = match insn.opcode {
        Opcode::Twi => {
            let a = i64::from(ctx.r[usize::from(insn.ra())] as i32);
            let b = i64::from(insn.simm());
            (a, b, a as u32 as u64, b as u32 as u64)
        }
        Opcode::Tdi => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = insn.simm() as i64 as u64;
            (a as i64, b as i64, a, b)
        }
        Opcode::Tw => {
            let a = i64::from(ctx.r[usize::from(insn.ra())] as i32);
            let b = i64::from(ctx.r[usize::from(insn.rb())] as i32);
            (a, b, a as u32 as u64, b as u32 as u64)
        }
        Opcode::Td => {
            let a = ctx.r[usize::from(insn.ra())];
            let b = ctx.r[usize::from(insn.rb())];
            (a as i64, b as i64, a, b)
        }
        _ => return false,
    };
    ((to & 0x10) != 0 && a_s < b_s)
        || ((to & 0x08) != 0 && a_s > b_s)
        || ((to & 0x04) != 0 && a_s == b_s)
        || ((to & 0x02) != 0 && a_u < b_u)
        || ((to & 0x01) != 0 && a_u > b_u)
}

/// Runs a guest instruction sequence in the reference interpreter starting at `start_pc`,
/// stopping when execution returns to `stop_lr` (default `0xFFFF_FFF0`), hits a syscall,
/// traps, or reaches `max_steps`.
pub fn run_until(
    ctx: &mut CpuContext,
    mem: &GuestMemory,
    hooks: &mut dyn InterpreterHooks,
    start_pc: u32,
    stop_lr: u32,
    max_steps: usize,
) -> (StepOutcome, usize) {
    let mut pc = start_pc;
    for step in 0..max_steps {
        if pc == stop_lr || ctx.halted != 0 {
            return (StepOutcome::Continue(pc), step);
        }
        let raw = mem.read_be_u32(pc);
        match step_instruction(ctx, mem, hooks, pc, raw) {
            StepOutcome::Continue(next) => pc = next,
            other => return (other, step + 1),
        }
    }
    (StepOutcome::Continue(pc), max_steps)
}

/// C-ABI fallback helper invoked by Cranelift-recompiled x86-64 code for complex AltiVec,
/// VMX128, FPSCR, or atomic reservation instructions.
///
/// # Safety
/// `ctx` must be a valid pointer to an initialized `CpuContext` whose `mem_base` points to the
/// 4 GiB guest memory reservation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xenrust_exec_fallback(ctx: *mut CpuContext, raw: u32, cia: u32) {
    if FALLBACK_PROFILE.load(Ordering::Relaxed) {
        let key = ((raw >> 26) << 11 | (raw & 0x7FF)) as usize;
        FALLBACK_HITS[key].fetch_add(1, Ordering::Relaxed);
        FALLBACK_SAMPLE[key].store(raw, Ordering::Relaxed);
    }
    // SAFETY: Caller passes the active thread's `CpuContext` with valid `mem_base`.
    let ctx_ref = unsafe { &mut *ctx };
    let borrowed_mem = std::mem::ManuallyDrop::new(crate::memory::GuestMemory::from_borrowed_base(
        ctx_ref.mem_base,
    ));
    let mut hooks = NoopHooks::default();
    let _ = step_instruction(ctx_ref, &borrowed_mem, &mut hooks, cia, raw);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_profile_counts_executions_per_instruction_kind() {
        let mem = GuestMemory::new().unwrap();
        let mut ctx = CpuContext::new(mem.base_ptr(), std::ptr::null_mut());
        let vaddfp = 0x1000_000A_u32; // vaddfp v0, v0, v0
        FALLBACK_PROFILE.store(true, std::sync::atomic::Ordering::Relaxed);
        for _ in 0..3 {
            // SAFETY: `ctx` has valid guest memory.
            unsafe { xenrust_exec_fallback(&mut ctx, vaddfp, 0x8200_0000) };
        }
        let hit = fallback_hits().into_iter().find(|&(raw, _)| raw == vaddfp);
        assert!(matches!(hit, Some((_, n)) if n >= 3), "{hit:?}");
    }

    #[test]
    fn bdnz_tests_only_the_low_32_bits_of_ctr() {
        // The CRT's `_fptostr` does `mtctr` of `lwz decpt + 6`: 0x1_0000_0001 for decpt -5. The
        // console (and Xenia) test CTR's low 32 bits, so the loop runs once, not 4 billion times.
        let mut ctx = CpuContext::new(std::ptr::null_mut(), std::ptr::null_mut());
        ctx.ctr = 0x1_0000_0001;
        assert!(
            !eval_branch_condition(&mut ctx, 16, 0),
            "bdnz falls through"
        );
        assert_eq!(ctx.ctr, 0x1_0000_0000);
        ctx.ctr = 0x1_0000_0001;
        assert!(eval_branch_condition(&mut ctx, 18, 0), "bdz branches");
    }

    #[test]
    fn dcbz_clears_32_bytes_and_dcbz128_the_whole_line() {
        // As Xenia: `dcbz` keeps the 32-byte block size code written for other PowerPCs expects.
        let mem = GuestMemory::new().unwrap();
        let mut ctx = CpuContext::new(mem.base_ptr(), std::ptr::null_mut());
        let line = 0x8201_0000u32;
        // dcbz r0, r6 / dcbz128 r0, r6, at an address in the line's second 32 bytes.
        for (raw, cleared) in [(0x7C00_37ECu32, 32..64), (0x7C20_37EC, 0..128)] {
            mem.write_bytes(line, &[0xA5; 128]).unwrap();
            ctx.r[6] = u64::from(line + 0x2F);
            // SAFETY: `ctx` has valid guest memory.
            unsafe { xenrust_exec_fallback(&mut ctx, raw, 0x8200_0000) };
            for (i, b) in mem.read_bytes(line, 128).into_iter().enumerate() {
                let want = if cleared.contains(&i) { 0 } else { 0xA5 };
                assert_eq!(b, want, "{raw:08X} byte {i}");
            }
        }
    }

    #[test]
    fn arithmetic_rounds_the_way_fpscr_rn_says() {
        // The CRT's `floor` sets RN to "toward zero" and adds then subtracts 2^52. Kinect Sports'
        // HLSL compiler takes constant register indices as floor(i + 0.5) this way.
        let mem = GuestMemory::new().unwrap();
        let mut ctx = CpuContext::new(mem.base_ptr(), std::ptr::null_mut());
        let two52 = f64::from_bits(0x4330_0000_0000_0000);
        let mut add_sub = |rn: u64, x: f64| {
            ctx.f[0] = f64::from_bits(rn);
            ctx.f[1] = x;
            ctx.f[5] = two52;
            // mtfsf 0xff, f0; fadd f4, f1, f5; fsub f1, f4, f5
            for raw in [0xFDFE_058E, 0xFC81_282A, 0xFC24_2828] {
                // SAFETY: `ctx` has valid guest memory.
                unsafe { xenrust_exec_fallback(&mut ctx, raw, 0x8200_0000) };
            }
            ctx.f[1]
        };
        assert_eq!(add_sub(1, 1.5), 1.0, "toward zero");
        assert_eq!(add_sub(2, 1.25), 2.0, "toward +infinity");
        assert_eq!(add_sub(3, 1.75), 1.0, "toward -infinity");
        assert_eq!(add_sub(0, 1.5), 2.0, "to nearest even");
    }
}
