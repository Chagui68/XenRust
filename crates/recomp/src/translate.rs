use std::collections::{BTreeMap, BTreeSet};

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    Block, BlockArg, ConstantData, InstBuilder, MemFlagsData, Type, Value, types,
};
use cranelift_frontend::{FunctionBuilder, Switch};
use cranelift_module::{FuncId, Module};

use xenrust_cpu::{XER_CA, ctx_offset, ppc_mask32, ppc_mask64};
use xenrust_ppc::{FunctionInfo, Instruction, Opcode, decode};

/// Runtime helper FuncIds declared in the Cranelift module.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeHelpers {
    /// `extern "C" fn(ctx: *mut CpuContext, raw: u32, cia: u32)`
    pub exec_fallback: FuncId,
    /// `extern "C" fn(ctx: *mut CpuContext, target: u32)`
    pub call_indirect: FuncId,
    /// `extern "C" fn(ctx: *mut CpuContext, lib_id: u32, ordinal: u32)`
    pub call_import: FuncId,
    /// `extern "C" fn(ctx: *mut CpuContext, hook_id: u32)`
    pub call_hook: FuncId,
    /// `extern "C" fn(ctx: *mut CpuContext, addr: u32) -> u32`
    pub mmio_read32: FuncId,
    /// `extern "C" fn(ctx: *mut CpuContext, addr: u32, val: u32)`
    pub mmio_write32: FuncId,
    /// `extern "C" fn(ctx: *mut CpuContext) -> u64`
    pub timebase: FuncId,
}

/// Statistics collected while translating a function or binary.
#[derive(Debug, Clone, Copy, Default)]
pub struct TranslateStats {
    pub total_insns: u64,
    pub native_insns: u64,
    pub fallback_insns: u64,
}

/// Translates a single Xbox 360 import thunk into a direct native call to `xenrust_call_import`.
pub fn translate_import_thunk<M: Module>(
    module: &mut M,
    builder: &mut FunctionBuilder<'_>,
    helpers: RuntimeHelpers,
    lib_id: u32,
    ordinal: u16,
) {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);

    let ctx = builder.block_params(entry)[0];
    let fref = module.declare_func_in_func(helpers.call_import, builder.func);
    let lib_v = builder.ins().iconst(types::I32, i64::from(lib_id));
    let ord_v = builder.ins().iconst(types::I32, i64::from(ordinal));
    builder.ins().call(fref, &[ctx, lib_v, ord_v]);
    builder.ins().return_(&[]);
}

/// Translates a native hook replacement (e.g., XDK NUI skeleton replacement per ADR-007).
pub fn translate_hook_stub<M: Module>(
    module: &mut M,
    builder: &mut FunctionBuilder<'_>,
    helpers: RuntimeHelpers,
    hook_id: u32,
) {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);

    let ctx = builder.block_params(entry)[0];
    let fref = module.declare_func_in_func(helpers.call_hook, builder.func);
    let hid = builder.ins().iconst(types::I32, i64::from(hook_id));
    builder.ins().call(fref, &[ctx, hid]);
    builder.ins().return_(&[]);
}

/// Translates one Xenon PowerPC function into Cranelift IR.
///
/// `code` holds the raw big-endian bytes covering `[func.start, func.end)`.
pub fn translate_function<M: Module>(
    module: &mut M,
    builder: &mut FunctionBuilder<'_>,
    func: &FunctionInfo,
    code: &[u8],
    known_funcs: &BTreeMap<u32, FuncId>,
    helpers: RuntimeHelpers,
    probe: bool,
) -> TranslateStats {
    let mut stats = TranslateStats::default();
    let word_count = code.len() / 4;
    if word_count == 0 {
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        builder.seal_block(entry);
        builder.ins().return_(&[]);
        return stats;
    }

    let mut insns: Vec<(u32, Instruction)> = Vec::with_capacity(word_count);
    for (i, chunk) in code.as_chunks::<4>().0.iter().enumerate() {
        let pc = func.start + (i as u32) * 4;
        insns.push((pc, decode(u32::from_be_bytes(*chunk))));
    }

    // Collect switch tables indexed by `bctr` address.
    let mut switch_by_pc: BTreeMap<u32, &[u32]> = BTreeMap::new();
    for sw in &func.switch_tables {
        switch_by_pc.insert(sw.bctr_addr, &sw.targets);
    }

    // 1. Identify all block-starting PCs inside [func.start, func.end).
    let mut block_starts: BTreeSet<u32> = BTreeSet::new();
    block_starts.insert(func.start);
    for &(pc, insn) in &insns {
        let next = pc + 4;
        match insn.opcode {
            Opcode::B | Opcode::Bc => {
                if let Some(target) = insn.branch_target(pc)
                    && !insn.lk()
                    && target >= func.start
                    && target < func.end
                    && (target - func.start).is_multiple_of(4)
                {
                    block_starts.insert(target);
                }
                if next < func.end {
                    block_starts.insert(next);
                }
            }
            Opcode::Bclr | Opcode::Bcctr => {
                if let Some(targets) = switch_by_pc.get(&pc) {
                    for &t in *targets {
                        if t >= func.start && t < func.end && (t - func.start).is_multiple_of(4) {
                            block_starts.insert(t);
                        }
                    }
                }
                if next < func.end {
                    block_starts.insert(next);
                }
            }
            _ => {}
        }
    }

    // 2. Create Cranelift blocks for each block start, plus a dedicated entry block.
    let mf_trusted = MemFlagsData::trusted();
    let mf_guest = MemFlagsData::new();

    let entry_block = builder.create_block();
    builder.append_block_params_for_function_params(entry_block);
    builder.switch_to_block(entry_block);
    let ctx = builder.block_params(entry_block)[0];
    let mem_base = builder
        .ins()
        .load(types::I64, mf_trusted, ctx, ctx_offset::MEM_BASE);
    if probe {
        // A probe reports the function's guest address as a hook id (>= 0x8000_0000) on entry.
        let fref = module.declare_func_in_func(helpers.call_hook, builder.func);
        let id = builder
            .ins()
            .iconst(types::I32, i64::from(func.start as i32));
        builder.ins().call(fref, &[ctx, id]);
    }

    let mut pc_to_block: BTreeMap<u32, Block> = BTreeMap::new();
    for &bpc in &block_starts {
        pc_to_block.insert(bpc, builder.create_block());
    }
    let first_block = pc_to_block[&func.start];
    builder.ins().jump(first_block, &[]);

    // 3. Emit each basic block.
    let mut emitter = Emitter {
        module,
        builder,
        ctx,
        mem_base,
        mf_trusted,
        mf_guest,
        func,
        known_funcs,
        helpers,
        pc_to_block: &pc_to_block,
        switch_by_pc: &switch_by_pc,
        stats: &mut stats,
    };

    let mut terminated = true;
    for &(pc, insn) in &insns {
        if let Some(&blk) = emitter.pc_to_block.get(&pc) {
            if !terminated {
                emitter.builder.ins().jump(blk, &[]);
            }
            emitter.builder.switch_to_block(blk);
            terminated = false;
        }
        if terminated {
            // Unreachable padding or dead instructions between blocks.
            continue;
        }
        terminated = emitter.emit_insn(pc, insn);
    }

    if !terminated {
        if emitter.known_funcs.contains_key(&func.end) {
            emitter.emit_call_target(func.end);
        }
        emitter.builder.ins().return_(&[]);
    }

    builder.seal_all_blocks();
    stats
}

struct Emitter<'a, 'b, M: Module> {
    module: &'a mut M,
    builder: &'a mut FunctionBuilder<'b>,
    ctx: Value,
    mem_base: Value,
    mf_trusted: MemFlagsData,
    mf_guest: MemFlagsData,
    func: &'a FunctionInfo,
    known_funcs: &'a BTreeMap<u32, FuncId>,
    helpers: RuntimeHelpers,
    pc_to_block: &'a BTreeMap<u32, Block>,
    switch_by_pc: &'a BTreeMap<u32, &'a [u32]>,
    stats: &'a mut TranslateStats,
}

impl<'a, 'b, M: Module> Emitter<'a, 'b, M> {
    #[inline]
    fn load_gpr(&mut self, reg: u8) -> Value {
        self.builder
            .ins()
            .load(types::I64, self.mf_trusted, self.ctx, ctx_offset::gpr(reg))
    }

    #[inline]
    fn load_gpr_or_zero(&mut self, reg: u8) -> Value {
        if reg == 0 {
            self.builder.ins().iconst(types::I64, 0)
        } else {
            self.load_gpr(reg)
        }
    }

    #[inline]
    fn store_gpr(&mut self, reg: u8, val: Value) {
        self.builder
            .ins()
            .store(self.mf_trusted, val, self.ctx, ctx_offset::gpr(reg));
    }

    #[inline]
    fn load_fpr(&mut self, reg: u8) -> Value {
        self.builder
            .ins()
            .load(types::F64, self.mf_trusted, self.ctx, ctx_offset::fpr(reg))
    }

    #[inline]
    fn store_fpr(&mut self, reg: u8, val: Value) {
        self.builder
            .ins()
            .store(self.mf_trusted, val, self.ctx, ctx_offset::fpr(reg));
    }

    #[inline]
    fn load_vr_lane(&mut self, vr: u8, lane: i32) -> Value {
        self.builder.ins().load(
            types::I32,
            self.mf_trusted,
            self.ctx,
            ctx_offset::vr(vr & 127) + lane * 4,
        )
    }

    #[inline]
    fn store_vr_lane(&mut self, vr: u8, lane: i32, val: Value) {
        self.builder.ins().store(
            self.mf_trusted,
            val,
            self.ctx,
            ctx_offset::vr(vr & 127) + lane * 4,
        );
    }

    #[inline]
    fn load_vr_f32(&mut self, vr: u8) -> [Value; 4] {
        [
            self.builder.ins().load(
                types::F32,
                self.mf_trusted,
                self.ctx,
                ctx_offset::vr(vr & 127),
            ),
            self.builder.ins().load(
                types::F32,
                self.mf_trusted,
                self.ctx,
                ctx_offset::vr(vr & 127) + 4,
            ),
            self.builder.ins().load(
                types::F32,
                self.mf_trusted,
                self.ctx,
                ctx_offset::vr(vr & 127) + 8,
            ),
            self.builder.ins().load(
                types::F32,
                self.mf_trusted,
                self.ctx,
                ctx_offset::vr(vr & 127) + 12,
            ),
        ]
    }

    #[inline]
    fn store_vr_f32(&mut self, vr: u8, lanes: [Value; 4]) {
        for (i, &v) in lanes.iter().enumerate() {
            self.builder.ins().store(
                self.mf_trusted,
                v,
                self.ctx,
                ctx_offset::vr(vr & 127) + (i as i32) * 4,
            );
        }
    }

    /// The aligned 16-byte guest block holding `ea`, as one big-endian `i128` (byte 0 on top).
    fn load_guest_block_be(&mut self, ea: Value) -> Value {
        let aligned = self.builder.ins().band_imm_s(ea, !0xF);
        let ptr = self.guest_ptr(aligned);
        let hi = self.builder.ins().load(types::I64, self.mf_guest, ptr, 0);
        let lo = self.builder.ins().load(types::I64, self.mf_guest, ptr, 8);
        let hi = self.builder.ins().bswap(hi);
        let lo = self.builder.ins().bswap(lo);
        self.builder.ins().iconcat(lo, hi)
    }

    /// Vector register `vr` as a SIMD value of type `ty`. Its four words are stored in host
    /// order, so big-endian byte `k` is SIMD byte `k ^ 3` and big-endian halfword `h` is SIMD
    /// halfword `h ^ 1`.
    fn load_vr_vec(&mut self, vr: u8, ty: Type) -> Value {
        self.builder
            .ins()
            .load(ty, self.mf_guest, self.ctx, ctx_offset::vr(vr & 127))
    }

    fn store_vr_vec(&mut self, vr: u8, v: Value) {
        self.builder
            .ins()
            .store(self.mf_guest, v, self.ctx, ctx_offset::vr(vr & 127));
    }

    /// Byte `m` of the result is byte `mask[m]` of the SIMD bytes of `a` then `b`.
    fn shuffle_bytes(&mut self, a: Value, b: Value, mask: impl Fn(usize) -> usize) -> Value {
        let bytes: Vec<u8> = (0..16).map(|m| mask(m) as u8).collect();
        let imm = self
            .builder
            .func
            .dfg
            .immediates
            .push(ConstantData::from(bytes));
        self.builder.ins().shuffle(a, b, imm)
    }

    /// Writes a big-endian `i128` (byte 0 on top) to vector register `vr`.
    fn store_vr_i128(&mut self, vr: u8, v: Value) {
        let (lo, hi) = self.builder.ins().isplit(v);
        for (lane, half) in [(0, hi), (2, lo)] {
            let top = self.builder.ins().ushr_imm_s(half, 32);
            let top = self.builder.ins().ireduce(types::I32, top);
            let bottom = self.builder.ins().ireduce(types::I32, half);
            self.store_vr_lane(vr, lane, top);
            self.store_vr_lane(vr, lane + 1, bottom);
        }
    }

    /// Vector register `vr` as one big-endian `i128` (byte 0 on top).
    fn load_vr_i128(&mut self, vr: u8) -> Value {
        let half = |s: &mut Self, lane: i32| {
            let hi = s.load_vr_lane(vr, lane);
            let lo = s.load_vr_lane(vr, lane + 1);
            let hi = s.builder.ins().uextend(types::I64, hi);
            let lo = s.builder.ins().uextend(types::I64, lo);
            let hi = s.builder.ins().ishl_imm_s(hi, 32);
            s.builder.ins().bor(hi, lo)
        };
        let hi = half(self, 0);
        let lo = half(self, 2);
        self.builder.ins().iconcat(lo, hi)
    }

    /// Stores bytes `p..p + size` of the big-endian block value `block` at `aligned + p` when
    /// `cond` is non-zero. Returns the next position: `p + size` if it stored, `p` if not.
    fn store_block_chunk(
        &mut self,
        aligned: Value,
        block: Value,
        p: Value,
        size: i64,
        cond: Value,
    ) -> Value {
        let store_blk = self.builder.create_block();
        let next = self.builder.create_block();
        self.builder.append_block_param(next, types::I64);
        self.builder
            .ins()
            .brif(cond, store_blk, &[], next, &[BlockArg::Value(p)]);

        self.builder.switch_to_block(store_blk);
        let bits = self.builder.ins().ishl_imm_s(p, 3);
        let top = self.builder.ins().ishl(block, bits);
        let amt = self.builder.ins().iconst(types::I64, 128 - 8 * size);
        let chunk = self.builder.ins().ushr(top, amt);
        let (lo, _) = self.builder.ins().isplit(chunk);
        let v = match size {
            8 => self.builder.ins().bswap(lo),
            4 => {
                let w = self.builder.ins().ireduce(types::I32, lo);
                self.builder.ins().bswap(w)
            }
            2 => {
                let h = self.builder.ins().ireduce(types::I16, lo);
                self.builder.ins().bswap(h)
            }
            _ => self.builder.ins().ireduce(types::I8, lo),
        };
        let addr = self.builder.ins().iadd(aligned, p);
        let ptr = self.guest_ptr(addr);
        self.builder.ins().store(self.mf_guest, v, ptr, 0);
        let np = self.builder.ins().iadd_imm_s(p, size);
        self.builder.ins().jump(next, &[BlockArg::Value(np)]);

        self.builder.switch_to_block(next);
        self.builder.block_params(next)[0]
    }

    #[inline]
    fn load_cr(&mut self) -> Value {
        self.builder
            .ins()
            .load(types::I32, self.mf_trusted, self.ctx, ctx_offset::CR)
    }

    #[inline]
    fn store_cr(&mut self, val: Value) {
        self.builder
            .ins()
            .store(self.mf_trusted, val, self.ctx, ctx_offset::CR);
    }

    #[inline]
    fn load_xer(&mut self) -> Value {
        self.builder
            .ins()
            .load(types::I32, self.mf_trusted, self.ctx, ctx_offset::XER)
    }

    #[inline]
    fn store_xer(&mut self, val: Value) {
        self.builder
            .ins()
            .store(self.mf_trusted, val, self.ctx, ctx_offset::XER);
    }

    fn set_xer_ca(&mut self, carry_i8: Value) {
        let xer = self.load_xer();
        let cleared = self
            .builder
            .ins()
            .band_imm_s(xer, i64::from(!XER_CA as i32));
        let ext = self.builder.ins().uextend(types::I32, carry_i8);
        let shifted = self.builder.ins().ishl_imm_s(ext, 29);
        let updated = self.builder.ins().bor(cleared, shifted);
        self.store_xer(updated);
    }

    fn xer_ca_u64(&mut self) -> Value {
        let xer = self.load_xer();
        let bit = self.builder.ins().ushr_imm_s(xer, 29);
        let masked = self.builder.ins().band_imm_s(bit, 1);
        self.builder.ins().uextend(types::I64, masked)
    }

    fn set_cr_field_bits(&mut self, field: u8, bits4: Value) {
        let shift = i64::from((7 - (field & 7)) * 4);
        let mask = !(0xFu32 << (shift as u32));
        let cr = self.load_cr();
        let cleared = self.builder.ins().band_imm_s(cr, i64::from(mask as i32));
        let placed = self.builder.ins().ishl_imm_s(bits4, shift);
        let updated = self.builder.ins().bor(cleared, placed);
        self.store_cr(updated);
    }

    /// Updates CR0 using Xbox 360 32-bit computation mode (`MSR.SF = 0`):
    /// truncates `res` to `i32` and compares signed against `0`.
    fn update_cr0(&mut self, res: Value) {
        let res32 = self.builder.ins().ireduce(types::I32, res);
        let zero32 = self.builder.ins().iconst(types::I32, 0);
        self.emit_cr_compare_signed(0, res32, zero32);
    }

    fn emit_cr_compare_signed(&mut self, crfd: u8, a: Value, b: Value) {
        let lt = self.builder.ins().icmp(IntCC::SignedLessThan, a, b);
        let gt = self.builder.ins().icmp(IntCC::SignedGreaterThan, a, b);
        let eq = self.builder.ins().icmp(IntCC::Equal, a, b);
        self.pack_cr_field(crfd, lt, gt, eq);
    }

    fn emit_cr_compare_unsigned(&mut self, crfd: u8, a: Value, b: Value) {
        let lt = self.builder.ins().icmp(IntCC::UnsignedLessThan, a, b);
        let gt = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, a, b);
        let eq = self.builder.ins().icmp(IntCC::Equal, a, b);
        self.pack_cr_field(crfd, lt, gt, eq);
    }

    fn pack_cr_field(&mut self, crfd: u8, lt: Value, gt: Value, eq: Value) {
        let lt32 = self.builder.ins().uextend(types::I32, lt);
        let gt32 = self.builder.ins().uextend(types::I32, gt);
        let eq32 = self.builder.ins().uextend(types::I32, eq);
        let xer = self.load_xer();
        let so32 = self.builder.ins().ushr_imm_s(xer, 31);
        let b3 = self.builder.ins().ishl_imm_s(lt32, 3);
        let b2 = self.builder.ins().ishl_imm_s(gt32, 2);
        let b1 = self.builder.ins().ishl_imm_s(eq32, 1);
        let t0 = self.builder.ins().bor(b3, b2);
        let t1 = self.builder.ins().bor(b1, so32);
        let bits = self.builder.ins().bor(t0, t1);
        self.set_cr_field_bits(crfd, bits);
    }

    fn guest_ptr(&mut self, ea64: Value) -> Value {
        let ea32 = self.builder.ins().ireduce(types::I32, ea64);
        let off = self.builder.ins().uextend(types::I64, ea32);
        self.builder.ins().iadd(self.mem_base, off)
    }

    fn ea_d(&mut self, insn: Instruction) -> Value {
        let base = self.load_gpr_or_zero(insn.ra());
        self.builder.ins().iadd_imm_s(base, i64::from(insn.simm()))
    }

    fn ea_ds(&mut self, insn: Instruction) -> Value {
        let base = self.load_gpr_or_zero(insn.ra());
        self.builder.ins().iadd_imm_s(base, i64::from(insn.ds()))
    }

    fn ea_x(&mut self, insn: Instruction) -> Value {
        let base = self.load_gpr_or_zero(insn.ra());
        let idx = self.load_gpr(insn.rb());
        self.builder.ins().iadd(base, idx)
    }

    /// Reads a 32-bit big-endian guest word, routing `0x7FC8_0000..0x8000_0000` to MMIO.
    fn load_guest_be32_mmio(&mut self, ea64: Value, swap_for_le: bool) -> Value {
        let ea32 = self.builder.ins().ireduce(types::I32, ea64);
        let rel = self.builder.ins().iadd_imm_s(ea32, -(0x7FC8_0000i64));
        let is_mmio = self
            .builder
            .ins()
            .icmp_imm_s(IntCC::UnsignedLessThan, rel, 0x0038_0000);

        let mmio_blk = self.builder.create_block();
        let ram_blk = self.builder.create_block();
        let merge_blk = self.builder.create_block();
        self.builder.append_block_param(merge_blk, types::I32);

        self.builder
            .ins()
            .brif(is_mmio, mmio_blk, &[], ram_blk, &[]);

        self.builder.switch_to_block(mmio_blk);
        let fref = self
            .module
            .declare_func_in_func(self.helpers.mmio_read32, self.builder.func);
        let call = self.builder.ins().call(fref, &[self.ctx, ea32]);
        let mut mv = self.builder.inst_results(call)[0];
        if swap_for_le {
            mv = self.builder.ins().bswap(mv);
        }
        self.builder.ins().jump(merge_blk, &[BlockArg::Value(mv)]);

        self.builder.switch_to_block(ram_blk);
        let off = self.builder.ins().uextend(types::I64, ea32);
        let ptr = self.builder.ins().iadd(self.mem_base, off);
        let raw = self.builder.ins().load(types::I32, self.mf_guest, ptr, 0);
        let rv = if swap_for_le {
            raw
        } else {
            self.builder.ins().bswap(raw)
        };
        self.builder.ins().jump(merge_blk, &[BlockArg::Value(rv)]);

        self.builder.switch_to_block(merge_blk);
        self.builder.block_params(merge_blk)[0]
    }

    /// Writes a 32-bit big-endian guest word, routing `0x7FC8_0000..0x8000_0000` to MMIO.
    fn store_guest_be32_mmio(&mut self, ea64: Value, val32: Value, swap_for_le: bool) {
        let ea32 = self.builder.ins().ireduce(types::I32, ea64);
        let rel = self.builder.ins().iadd_imm_s(ea32, -(0x7FC8_0000i64));
        let is_mmio = self
            .builder
            .ins()
            .icmp_imm_s(IntCC::UnsignedLessThan, rel, 0x0038_0000);

        let mmio_blk = self.builder.create_block();
        let ram_blk = self.builder.create_block();
        let merge_blk = self.builder.create_block();

        self.builder
            .ins()
            .brif(is_mmio, mmio_blk, &[], ram_blk, &[]);

        self.builder.switch_to_block(mmio_blk);
        let fref = self
            .module
            .declare_func_in_func(self.helpers.mmio_write32, self.builder.func);
        let mv = if swap_for_le {
            self.builder.ins().bswap(val32)
        } else {
            val32
        };
        self.builder.ins().call(fref, &[self.ctx, ea32, mv]);
        self.builder.ins().jump(merge_blk, &[]);

        self.builder.switch_to_block(ram_blk);
        let off = self.builder.ins().uextend(types::I64, ea32);
        let ptr = self.builder.ins().iadd(self.mem_base, off);
        let sv = if swap_for_le {
            val32
        } else {
            self.builder.ins().bswap(val32)
        };
        self.builder.ins().store(self.mf_guest, sv, ptr, 0);
        self.builder.ins().jump(merge_blk, &[]);

        self.builder.switch_to_block(merge_blk);
    }

    fn emit_fallback(&mut self, pc: u32, raw: u32) {
        self.stats.fallback_insns += 1;
        let fref = self
            .module
            .declare_func_in_func(self.helpers.exec_fallback, self.builder.func);
        let raw_v = self.builder.ins().iconst(types::I32, i64::from(raw));
        let cia_v = self.builder.ins().iconst(types::I32, i64::from(pc));
        self.builder.ins().call(fref, &[self.ctx, raw_v, cia_v]);
    }

    fn emit_call_target(&mut self, target: u32) {
        if let Some(&fid) = self.known_funcs.get(&target) {
            let fref = self.module.declare_func_in_func(fid, self.builder.func);
            self.builder.ins().call(fref, &[self.ctx]);
        } else {
            let fref = self
                .module
                .declare_func_in_func(self.helpers.call_indirect, self.builder.func);
            let tv = self.builder.ins().iconst(types::I32, i64::from(target));
            self.builder.ins().call(fref, &[self.ctx, tv]);
        }
    }

    fn eval_bo_bi(&mut self, bo: u8, bi: u8) -> Value {
        let ctr_ok = if (bo & 0x04) == 0 {
            let ctr =
                self.builder
                    .ins()
                    .load(types::I64, self.mf_trusted, self.ctx, ctx_offset::CTR);
            let dec = self.builder.ins().iadd_imm_s(ctr, -1);
            self.builder
                .ins()
                .store(self.mf_trusted, dec, self.ctx, ctx_offset::CTR);
            // Only the low 32 bits count, as on the console (Xenia truncates the same way).
            let dec32 = self.builder.ins().ireduce(types::I32, dec);
            if (bo & 0x02) != 0 {
                self.builder.ins().icmp_imm_s(IntCC::Equal, dec32, 0)
            } else {
                self.builder.ins().icmp_imm_s(IntCC::NotEqual, dec32, 0)
            }
        } else {
            self.builder.ins().iconst(types::I8, 1)
        };

        let cond_ok = if (bo & 0x10) == 0 {
            let cr = self.load_cr();
            let bit = self.builder.ins().ushr_imm_s(cr, i64::from(31 - (bi & 31)));
            let bit1 = self.builder.ins().band_imm_s(bit, 1);
            let expect = i64::from((bo & 0x08) != 0);
            self.builder.ins().icmp_imm_s(IntCC::Equal, bit1, expect)
        } else {
            self.builder.ins().iconst(types::I8, 1)
        };

        self.builder.ins().band(ctr_ok, cond_ok)
    }

    /// Emits IR for one instruction. Returns `true` if the current Cranelift block is terminated.
    fn emit_insn(&mut self, pc: u32, insn: Instruction) -> bool {
        self.stats.total_insns += 1;
        let next_pc = pc.wrapping_add(4);

        match insn.opcode {
            // =========================================================================
            // Branches & calls (Step 4.2 + 4.4)
            // =========================================================================
            Opcode::B => {
                self.stats.native_insns += 1;
                let target = insn.branch_target(pc).unwrap_or(next_pc);
                if insn.lk() {
                    let lr_v = self.builder.ins().iconst(types::I64, i64::from(next_pc));
                    self.builder
                        .ins()
                        .store(self.mf_trusted, lr_v, self.ctx, ctx_offset::LR);
                    self.emit_call_target(target);
                    return false;
                }
                if let Some(&blk) = self.pc_to_block.get(&target) {
                    self.builder.ins().jump(blk, &[]);
                } else {
                    // Tail call outside this function
                    self.emit_call_target(target);
                    self.builder.ins().return_(&[]);
                }
                true
            }
            Opcode::Bc => {
                self.stats.native_insns += 1;
                let target = insn.branch_target(pc).unwrap_or(next_pc);
                let taken = self.eval_bo_bi(insn.rt(), insn.ra());
                if insn.lk() {
                    let lr_v = self.builder.ins().iconst(types::I64, i64::from(next_pc));
                    self.builder
                        .ins()
                        .store(self.mf_trusted, lr_v, self.ctx, ctx_offset::LR);
                    let call_blk = self.builder.create_block();
                    let cont_blk = self.builder.create_block();
                    self.builder.ins().brif(taken, call_blk, &[], cont_blk, &[]);
                    self.builder.switch_to_block(call_blk);
                    self.emit_call_target(target);
                    self.builder.ins().jump(cont_blk, &[]);
                    self.builder.switch_to_block(cont_blk);
                    return false;
                }
                let fall_blk = self.pc_to_block.get(&next_pc).copied();
                if let Some(&tblk) = self.pc_to_block.get(&target) {
                    if insn.is_unconditional_bo() {
                        self.builder.ins().jump(tblk, &[]);
                    } else if let Some(fblk) = fall_blk {
                        self.builder.ins().brif(taken, tblk, &[], fblk, &[]);
                    } else {
                        let ret_blk = self.builder.create_block();
                        self.builder.ins().brif(taken, tblk, &[], ret_blk, &[]);
                        self.builder.switch_to_block(ret_blk);
                        self.builder.ins().return_(&[]);
                    }
                    true
                } else {
                    // Conditional tail call
                    let tail_blk = self.builder.create_block();
                    let cont_blk = fall_blk.unwrap_or_else(|| self.builder.create_block());
                    self.builder.ins().brif(taken, tail_blk, &[], cont_blk, &[]);
                    self.builder.switch_to_block(tail_blk);
                    self.emit_call_target(target);
                    self.builder.ins().return_(&[]);
                    if fall_blk.is_none() {
                        self.builder.switch_to_block(cont_blk);
                        if self.known_funcs.contains_key(&next_pc) {
                            self.emit_call_target(next_pc);
                        }
                        self.builder.ins().return_(&[]);
                    }
                    true
                }
            }
            Opcode::Bclr => {
                self.stats.native_insns += 1;
                let taken = self.eval_bo_bi(insn.rt(), insn.ra());
                if insn.lk() {
                    let lr_old = self.builder.ins().load(
                        types::I64,
                        self.mf_trusted,
                        self.ctx,
                        ctx_offset::LR,
                    );
                    let target32 = self.builder.ins().ireduce(types::I32, lr_old);
                    let lr_new = self.builder.ins().iconst(types::I64, i64::from(next_pc));
                    self.builder
                        .ins()
                        .store(self.mf_trusted, lr_new, self.ctx, ctx_offset::LR);
                    let call_blk = self.builder.create_block();
                    let cont_blk = self.builder.create_block();
                    self.builder.ins().brif(taken, call_blk, &[], cont_blk, &[]);
                    self.builder.switch_to_block(call_blk);
                    let fref = self
                        .module
                        .declare_func_in_func(self.helpers.call_indirect, self.builder.func);
                    self.builder.ins().call(fref, &[self.ctx, target32]);
                    self.builder.ins().jump(cont_blk, &[]);
                    self.builder.switch_to_block(cont_blk);
                    return false;
                }
                if insn.is_unconditional_bo() {
                    self.builder.ins().return_(&[]);
                    return true;
                }
                let ret_blk = self.builder.create_block();
                let fall_blk = self
                    .pc_to_block
                    .get(&next_pc)
                    .copied()
                    .unwrap_or_else(|| self.builder.create_block());
                self.builder.ins().brif(taken, ret_blk, &[], fall_blk, &[]);
                self.builder.switch_to_block(ret_blk);
                self.builder.ins().return_(&[]);
                if !self.pc_to_block.contains_key(&next_pc) {
                    self.builder.switch_to_block(fall_blk);
                    if self.known_funcs.contains_key(&next_pc) {
                        self.emit_call_target(next_pc);
                    }
                    self.builder.ins().return_(&[]);
                }
                true
            }
            Opcode::Bcctr => {
                self.stats.native_insns += 1;
                let ctr =
                    self.builder
                        .ins()
                        .load(types::I64, self.mf_trusted, self.ctx, ctx_offset::CTR);
                let target32 = self.builder.ins().ireduce(types::I32, ctr);
                let cond_ok = if (insn.rt() & 0x10) == 0 {
                    let cr = self.load_cr();
                    let bit = self
                        .builder
                        .ins()
                        .ushr_imm_s(cr, i64::from(31 - (insn.ra() & 31)));
                    let bit1 = self.builder.ins().band_imm_s(bit, 1);
                    let expect = i64::from((insn.rt() & 0x08) != 0);
                    self.builder.ins().icmp_imm_s(IntCC::Equal, bit1, expect)
                } else {
                    self.builder.ins().iconst(types::I8, 1)
                };

                if insn.lk() {
                    let lr_new = self.builder.ins().iconst(types::I64, i64::from(next_pc));
                    self.builder
                        .ins()
                        .store(self.mf_trusted, lr_new, self.ctx, ctx_offset::LR);
                    let call_blk = self.builder.create_block();
                    let cont_blk = self.builder.create_block();
                    self.builder
                        .ins()
                        .brif(cond_ok, call_blk, &[], cont_blk, &[]);
                    self.builder.switch_to_block(call_blk);
                    let fref = self
                        .module
                        .declare_func_in_func(self.helpers.call_indirect, self.builder.func);
                    self.builder.ins().call(fref, &[self.ctx, target32]);
                    self.builder.ins().jump(cont_blk, &[]);
                    self.builder.switch_to_block(cont_blk);
                    return false;
                }

                // Switch table multi-way jump if detected for this `bctr`!
                if let Some(&targets) = self.switch_by_pc.get(&pc) {
                    let default_blk = self.builder.create_block();
                    let mut sw = Switch::new();
                    let mut seen = BTreeSet::new();
                    for &t in targets {
                        if seen.insert(t)
                            && let Some(&tblk) = self.pc_to_block.get(&t)
                        {
                            sw.set_entry(u128::from(t), tblk);
                        }
                    }
                    sw.emit(self.builder, target32, default_blk);
                    self.builder.switch_to_block(default_blk);
                    let fref = self
                        .module
                        .declare_func_in_func(self.helpers.call_indirect, self.builder.func);
                    self.builder.ins().call(fref, &[self.ctx, target32]);
                    self.builder.ins().return_(&[]);
                    return true;
                }

                let call_blk = self.builder.create_block();
                if insn.is_unconditional_bo() {
                    self.builder.ins().jump(call_blk, &[]);
                    self.builder.switch_to_block(call_blk);
                    let fref = self
                        .module
                        .declare_func_in_func(self.helpers.call_indirect, self.builder.func);
                    self.builder.ins().call(fref, &[self.ctx, target32]);
                    self.builder.ins().return_(&[]);
                    return true;
                }
                let fall_blk = self
                    .pc_to_block
                    .get(&next_pc)
                    .copied()
                    .unwrap_or_else(|| self.builder.create_block());
                self.builder
                    .ins()
                    .brif(cond_ok, call_blk, &[], fall_blk, &[]);
                self.builder.switch_to_block(call_blk);
                let fref = self
                    .module
                    .declare_func_in_func(self.helpers.call_indirect, self.builder.func);
                self.builder.ins().call(fref, &[self.ctx, target32]);
                self.builder.ins().return_(&[]);
                if !self.pc_to_block.contains_key(&next_pc) {
                    self.builder.switch_to_block(fall_blk);
                    if self.known_funcs.contains_key(&next_pc) {
                        self.emit_call_target(next_pc);
                    }
                    self.builder.ins().return_(&[]);
                }
                true
            }

            // =========================================================================
            // Integer immediate, arithmetic, compare, logical, rotate/shift (Step 4.2)
            // =========================================================================
            Opcode::Addi => {
                self.stats.native_insns += 1;
                let base = self.load_gpr_or_zero(insn.ra());
                let res = self.builder.ins().iadd_imm_s(base, i64::from(insn.simm()));
                self.store_gpr(insn.rt(), res);
                false
            }
            Opcode::Addis => {
                self.stats.native_insns += 1;
                let base = self.load_gpr_or_zero(insn.ra());
                let res = self
                    .builder
                    .ins()
                    .iadd_imm_s(base, i64::from(insn.simm()) << 16);
                self.store_gpr(insn.rt(), res);
                false
            }
            Opcode::Addic | Opcode::AddicDot => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let imm = i64::from(insn.simm());
                let res = self.builder.ins().iadd_imm_s(a, imm);
                let a32 = self.builder.ins().ireduce(types::I32, a);
                let b32 = self.builder.ins().iconst(types::I32, imm);
                let (_, carry) = self.builder.ins().uadd_overflow(a32, b32);
                self.store_gpr(insn.rt(), res);
                self.set_xer_ca(carry);
                if insn.opcode == Opcode::AddicDot {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Subfic => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let imm = i64::from(insn.simm());
                let b = self.builder.ins().iconst(types::I64, imm);
                let res = self.builder.ins().isub(b, a);
                let a32 = self.builder.ins().ireduce(types::I32, a);
                let na32 = self.builder.ins().bnot(a32);
                let b32 = self.builder.ins().iconst(types::I32, imm);
                let one32 = self.builder.ins().iconst(types::I32, 1);
                let (s1, c1) = self.builder.ins().uadd_overflow(na32, b32);
                let (_, c2) = self.builder.ins().uadd_overflow(s1, one32);
                let carry = self.builder.ins().bor(c1, c2);
                self.store_gpr(insn.rt(), res);
                self.set_xer_ca(carry);
                false
            }
            Opcode::Mulli => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let res = self.builder.ins().imul_imm_s(a, i64::from(insn.simm()));
                self.store_gpr(insn.rt(), res);
                false
            }
            Opcode::Cmpi => {
                self.stats.native_insns += 1;
                let raw_a = self.load_gpr(insn.ra());
                let a = if insn.cmp_l() {
                    raw_a
                } else {
                    let a32 = self.builder.ins().ireduce(types::I32, raw_a);
                    self.builder.ins().sextend(types::I64, a32)
                };
                let b = self
                    .builder
                    .ins()
                    .iconst(types::I64, i64::from(insn.simm()));
                self.emit_cr_compare_signed(insn.crfd(), a, b);
                false
            }
            Opcode::Cmpli => {
                self.stats.native_insns += 1;
                let raw_a = self.load_gpr(insn.ra());
                let a = if insn.cmp_l() {
                    raw_a
                } else {
                    let a32 = self.builder.ins().ireduce(types::I32, raw_a);
                    self.builder.ins().uextend(types::I64, a32)
                };
                let b = self
                    .builder
                    .ins()
                    .iconst(types::I64, i64::from(insn.uimm()));
                self.emit_cr_compare_unsigned(insn.crfd(), a, b);
                false
            }
            Opcode::Cmp => {
                self.stats.native_insns += 1;
                let ra = self.load_gpr(insn.ra());
                let rb = self.load_gpr(insn.rb());
                let (a, b) = if insn.cmp_l() {
                    (ra, rb)
                } else {
                    let a32 = self.builder.ins().ireduce(types::I32, ra);
                    let b32 = self.builder.ins().ireduce(types::I32, rb);
                    (
                        self.builder.ins().sextend(types::I64, a32),
                        self.builder.ins().sextend(types::I64, b32),
                    )
                };
                self.emit_cr_compare_signed(insn.crfd(), a, b);
                false
            }
            Opcode::Cmpl => {
                self.stats.native_insns += 1;
                let ra = self.load_gpr(insn.ra());
                let rb = self.load_gpr(insn.rb());
                let (a, b) = if insn.cmp_l() {
                    (ra, rb)
                } else {
                    let a32 = self.builder.ins().ireduce(types::I32, ra);
                    let b32 = self.builder.ins().ireduce(types::I32, rb);
                    (
                        self.builder.ins().uextend(types::I64, a32),
                        self.builder.ins().uextend(types::I64, b32),
                    )
                };
                self.emit_cr_compare_unsigned(insn.crfd(), a, b);
                false
            }
            Opcode::Ori => {
                self.stats.native_insns += 1;
                if insn.raw != 0x6000_0000 {
                    let s = self.load_gpr(insn.rt());
                    let res = self.builder.ins().bor_imm_s(s, i64::from(insn.uimm()));
                    self.store_gpr(insn.ra(), res);
                }
                false
            }
            Opcode::Oris => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let res = self
                    .builder
                    .ins()
                    .bor_imm_s(s, i64::from(insn.uimm()) << 16);
                self.store_gpr(insn.ra(), res);
                false
            }
            Opcode::Xori => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let res = self.builder.ins().bxor_imm_s(s, i64::from(insn.uimm()));
                self.store_gpr(insn.ra(), res);
                false
            }
            Opcode::Xoris => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let res = self
                    .builder
                    .ins()
                    .bxor_imm_s(s, i64::from(insn.uimm()) << 16);
                self.store_gpr(insn.ra(), res);
                false
            }
            Opcode::AndiDot => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let res = self.builder.ins().band_imm_s(s, i64::from(insn.uimm()));
                self.store_gpr(insn.ra(), res);
                self.update_cr0(res);
                false
            }
            Opcode::AndisDot => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let res = self
                    .builder
                    .ins()
                    .band_imm_s(s, i64::from(insn.uimm()) << 16);
                self.store_gpr(insn.ra(), res);
                self.update_cr0(res);
                false
            }
            Opcode::Add if !insn.oe() => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let res = self.builder.ins().iadd(a, b);
                self.store_gpr(insn.rt(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Addc if !insn.oe() => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let res = self.builder.ins().iadd(a, b);
                let a32 = self.builder.ins().ireduce(types::I32, a);
                let b32 = self.builder.ins().ireduce(types::I32, b);
                let (_, carry) = self.builder.ins().uadd_overflow(a32, b32);
                self.store_gpr(insn.rt(), res);
                self.set_xer_ca(carry);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Adde | Opcode::Addze | Opcode::Addme if !insn.oe() => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = match insn.opcode {
                    Opcode::Adde => self.load_gpr(insn.rb()),
                    Opcode::Addze => self.builder.ins().iconst(types::I64, 0),
                    _ => self.builder.ins().iconst(types::I64, -1),
                };
                let c = self.xer_ca_u64();
                let s64 = self.builder.ins().iadd(a, b);
                let res = self.builder.ins().iadd(s64, c);
                let a32 = self.builder.ins().ireduce(types::I32, a);
                let b32 = self.builder.ins().ireduce(types::I32, b);
                let c32 = self.builder.ins().ireduce(types::I32, c);
                let (s1, c1) = self.builder.ins().uadd_overflow(a32, b32);
                let (_, c2) = self.builder.ins().uadd_overflow(s1, c32);
                let carry = self.builder.ins().bor(c1, c2);
                self.store_gpr(insn.rt(), res);
                self.set_xer_ca(carry);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Subf if !insn.oe() => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let res = self.builder.ins().isub(b, a);
                self.store_gpr(insn.rt(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Subfc if !insn.oe() => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let res = self.builder.ins().isub(b, a);
                let a32 = self.builder.ins().ireduce(types::I32, a);
                let na32 = self.builder.ins().bnot(a32);
                let b32 = self.builder.ins().ireduce(types::I32, b);
                let one32 = self.builder.ins().iconst(types::I32, 1);
                let (s1, c1) = self.builder.ins().uadd_overflow(na32, b32);
                let (_, c2) = self.builder.ins().uadd_overflow(s1, one32);
                let carry = self.builder.ins().bor(c1, c2);
                self.store_gpr(insn.rt(), res);
                self.set_xer_ca(carry);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Subfe | Opcode::Subfze | Opcode::Subfme if !insn.oe() => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let na = self.builder.ins().bnot(a);
                let b = match insn.opcode {
                    Opcode::Subfe => self.load_gpr(insn.rb()),
                    Opcode::Subfze => self.builder.ins().iconst(types::I64, 0),
                    _ => self.builder.ins().iconst(types::I64, -1),
                };
                let c = self.xer_ca_u64();
                let s64 = self.builder.ins().iadd(na, b);
                let res = self.builder.ins().iadd(s64, c);
                let na32 = self.builder.ins().ireduce(types::I32, na);
                let b32 = self.builder.ins().ireduce(types::I32, b);
                let c32 = self.builder.ins().ireduce(types::I32, c);
                let (s1, c1) = self.builder.ins().uadd_overflow(na32, b32);
                let (_, c2) = self.builder.ins().uadd_overflow(s1, c32);
                let carry = self.builder.ins().bor(c1, c2);
                self.store_gpr(insn.rt(), res);
                self.set_xer_ca(carry);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Neg if !insn.oe() => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let res = self.builder.ins().ineg(a);
                self.store_gpr(insn.rt(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Mullw if !insn.oe() => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let a32 = self.builder.ins().ireduce(types::I32, a);
                let b32 = self.builder.ins().ireduce(types::I32, b);
                let as64 = self.builder.ins().sextend(types::I64, a32);
                let bs64 = self.builder.ins().sextend(types::I64, b32);
                let res = self.builder.ins().imul(as64, bs64);
                self.store_gpr(insn.rt(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Mulhw => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let a32 = self.builder.ins().ireduce(types::I32, a);
                let b32 = self.builder.ins().ireduce(types::I32, b);
                let as64 = self.builder.ins().sextend(types::I64, a32);
                let bs64 = self.builder.ins().sextend(types::I64, b32);
                let prod = self.builder.ins().imul(as64, bs64);
                let hi = self.builder.ins().ushr_imm_s(prod, 32);
                self.store_gpr(insn.rt(), hi);
                if insn.rc() {
                    self.update_cr0(hi);
                }
                false
            }
            Opcode::Mulhwu => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let a32 = self.builder.ins().ireduce(types::I32, a);
                let b32 = self.builder.ins().ireduce(types::I32, b);
                let au64 = self.builder.ins().uextend(types::I64, a32);
                let bu64 = self.builder.ins().uextend(types::I64, b32);
                let prod = self.builder.ins().imul(au64, bu64);
                let hi = self.builder.ins().ushr_imm_s(prod, 32);
                self.store_gpr(insn.rt(), hi);
                if insn.rc() {
                    self.update_cr0(hi);
                }
                false
            }
            Opcode::Mulld if !insn.oe() => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let res = self.builder.ins().imul(a, b);
                self.store_gpr(insn.rt(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Mulhd => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let res = self.builder.ins().smulhi(a, b);
                self.store_gpr(insn.rt(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Mulhdu => {
                self.stats.native_insns += 1;
                let a = self.load_gpr(insn.ra());
                let b = self.load_gpr(insn.rb());
                let res = self.builder.ins().umulhi(a, b);
                self.store_gpr(insn.rt(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::And
            | Opcode::Andc
            | Opcode::Or
            | Opcode::Orc
            | Opcode::Xor
            | Opcode::Nand
            | Opcode::Nor
            | Opcode::Eqv => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let b = self.load_gpr(insn.rb());
                let res = match insn.opcode {
                    Opcode::And => self.builder.ins().band(s, b),
                    Opcode::Andc => self.builder.ins().band_not(s, b),
                    Opcode::Or => self.builder.ins().bor(s, b),
                    Opcode::Orc => self.builder.ins().bor_not(s, b),
                    Opcode::Xor => self.builder.ins().bxor(s, b),
                    Opcode::Nand => {
                        let t = self.builder.ins().band(s, b);
                        self.builder.ins().bnot(t)
                    }
                    Opcode::Nor => {
                        let t = self.builder.ins().bor(s, b);
                        self.builder.ins().bnot(t)
                    }
                    Opcode::Eqv => {
                        let t = self.builder.ins().bxor(s, b);
                        self.builder.ins().bnot(t)
                    }
                    _ => s,
                };
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Extsb | Opcode::Extsh | Opcode::Extsw => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let res = match insn.opcode {
                    Opcode::Extsb => {
                        let v8 = self.builder.ins().ireduce(types::I8, s);
                        self.builder.ins().sextend(types::I64, v8)
                    }
                    Opcode::Extsh => {
                        let v16 = self.builder.ins().ireduce(types::I16, s);
                        self.builder.ins().sextend(types::I64, v16)
                    }
                    _ => {
                        let v32 = self.builder.ins().ireduce(types::I32, s);
                        self.builder.ins().sextend(types::I64, v32)
                    }
                };
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Cntlzw => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let s32 = self.builder.ins().ireduce(types::I32, s);
                let clz = self.builder.ins().clz(s32);
                let res = self.builder.ins().uextend(types::I64, clz);
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Cntlzd => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let res = self.builder.ins().clz(s);
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Slw | Opcode::Srw => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let s32 = self.builder.ins().ireduce(types::I32, s);
                let b = self.load_gpr(insn.rb());
                let sh = self.builder.ins().band_imm_s(b, 0x3F);
                let sh32 = self.builder.ins().ireduce(types::I32, sh);
                let in_range = self
                    .builder
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedLessThan, sh32, 32);
                let shifted = if insn.opcode == Opcode::Slw {
                    self.builder.ins().ishl(s32, sh32)
                } else {
                    self.builder.ins().ushr(s32, sh32)
                };
                let zero = self.builder.ins().iconst(types::I32, 0);
                let res32 = self.builder.ins().select(in_range, shifted, zero);
                let res = self.builder.ins().uextend(types::I64, res32);
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Sraw | Opcode::Srawi => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let s32 = self.builder.ins().ireduce(types::I32, s);
                let sh = if insn.opcode == Opcode::Srawi {
                    self.builder.ins().iconst(types::I64, i64::from(insn.rb()))
                } else {
                    let b = self.load_gpr(insn.rb());
                    self.builder.ins().band_imm_s(b, 0x3F)
                };
                // Shift amounts 32..63 fill with the sign: clamp the shift to 31.
                let sh32 = self.builder.ins().ireduce(types::I32, sh);
                let thirty_one = self.builder.ins().iconst(types::I32, 31);
                let eff = self.builder.ins().umin(sh32, thirty_one);
                let res32 = self.builder.ins().sshr(s32, eff);
                let res = self.builder.ins().sextend(types::I64, res32);
                // CA: negative source and some 1 bits shifted out.
                let one = self.builder.ins().iconst(types::I64, 1);
                let bit = self.builder.ins().ishl(one, sh);
                let mask = self.builder.ins().iadd_imm_s(bit, -1);
                let low = self.builder.ins().uextend(types::I64, s32);
                let lost = self.builder.ins().band(low, mask);
                let any_lost = self.builder.ins().icmp_imm_s(IntCC::NotEqual, lost, 0);
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, s32, 0);
                let ca = self.builder.ins().band(neg, any_lost);
                self.set_xer_ca(ca);
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Sld | Opcode::Srd => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let b = self.load_gpr(insn.rb());
                let sh = self.builder.ins().band_imm_s(b, 0x7F);
                let in_range = self
                    .builder
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedLessThan, sh, 64);
                let shifted = if insn.opcode == Opcode::Sld {
                    self.builder.ins().ishl(s, sh)
                } else {
                    self.builder.ins().ushr(s, sh)
                };
                let zero = self.builder.ins().iconst(types::I64, 0);
                let res = self.builder.ins().select(in_range, shifted, zero);
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Rlwimi => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let s32 = self.builder.ins().ireduce(types::I32, s);
                let rot32 = self.builder.ins().rotl_imm_s(s32, i64::from(insn.rb()));
                let rot64 = self.builder.ins().uextend(types::I64, rot32);
                let mask = ppc_mask32(insn.fc(), insn.me());
                let mask_v = self.builder.ins().iconst(types::I64, mask as i64);
                let nmask_v = self.builder.ins().iconst(types::I64, (!mask) as i64);
                let old = self.load_gpr(insn.ra());
                let p1 = self.builder.ins().band(rot64, mask_v);
                let p2 = self.builder.ins().band(old, nmask_v);
                let res = self.builder.ins().bor(p1, p2);
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Rlwinm | Opcode::Rlwnm => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let s32 = self.builder.ins().ireduce(types::I32, s);
                let rot32 = if insn.opcode == Opcode::Rlwinm {
                    self.builder.ins().rotl_imm_s(s32, i64::from(insn.rb()))
                } else {
                    let b = self.load_gpr(insn.rb());
                    let sh = self.builder.ins().ireduce(types::I32, b);
                    self.builder.ins().rotl(s32, sh)
                };
                let rot64 = self.builder.ins().uextend(types::I64, rot32);
                let mask = ppc_mask32(insn.fc(), insn.me());
                let mask_v = self.builder.ins().iconst(types::I64, mask as i64);
                let res = self.builder.ins().band(rot64, mask_v);
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Rldicl | Opcode::Rldcl => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let rot = if insn.opcode == Opcode::Rldicl {
                    self.builder.ins().rotl_imm_s(s, i64::from(insn.sh64()))
                } else {
                    let b = self.load_gpr(insn.rb());
                    self.builder.ins().rotl(s, b)
                };
                let mask = ppc_mask64(insn.mb64(), 63);
                let mask_v = self.builder.ins().iconst(types::I64, mask as i64);
                let res = self.builder.ins().band(rot, mask_v);
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Rldicr | Opcode::Rldcr => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let rot = if insn.opcode == Opcode::Rldicr {
                    self.builder.ins().rotl_imm_s(s, i64::from(insn.sh64()))
                } else {
                    let b = self.load_gpr(insn.rb());
                    self.builder.ins().rotl(s, b)
                };
                let mask = ppc_mask64(0, insn.mb64());
                let mask_v = self.builder.ins().iconst(types::I64, mask as i64);
                let res = self.builder.ins().band(rot, mask_v);
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }
            Opcode::Rldic | Opcode::Rldimi => {
                self.stats.native_insns += 1;
                let s = self.load_gpr(insn.rt());
                let sh = insn.sh64();
                let rot = self.builder.ins().rotl_imm_s(s, i64::from(sh));
                let mask = ppc_mask64(insn.mb64(), 63u8.saturating_sub(sh));
                let mask_v = self.builder.ins().iconst(types::I64, mask as i64);
                let masked = self.builder.ins().band(rot, mask_v);
                let res = if insn.opcode == Opcode::Rldimi {
                    let old = self.load_gpr(insn.ra());
                    let nmask_v = self.builder.ins().iconst(types::I64, (!mask) as i64);
                    let kept = self.builder.ins().band(old, nmask_v);
                    self.builder.ins().bor(masked, kept)
                } else {
                    masked
                };
                self.store_gpr(insn.ra(), res);
                if insn.rc() {
                    self.update_cr0(res);
                }
                false
            }

            // =========================================================================
            // CR & SPR
            // =========================================================================
            Opcode::Mfcr => {
                self.stats.native_insns += 1;
                let cr = self.load_cr();
                let cr64 = self.builder.ins().uextend(types::I64, cr);
                self.store_gpr(insn.rt(), cr64);
                false
            }
            Opcode::Mfspr => {
                self.stats.native_insns += 1;
                let val = match insn.spr() {
                    1 => {
                        let x = self.load_xer();
                        self.builder.ins().uextend(types::I64, x)
                    }
                    8 => self.builder.ins().load(
                        types::I64,
                        self.mf_trusted,
                        self.ctx,
                        ctx_offset::LR,
                    ),
                    9 => self.builder.ins().load(
                        types::I64,
                        self.mf_trusted,
                        self.ctx,
                        ctx_offset::CTR,
                    ),
                    268 | 269 => {
                        let fref = self
                            .module
                            .declare_func_in_func(self.helpers.timebase, self.builder.func);
                        let call = self.builder.ins().call(fref, &[self.ctx]);
                        let tb = self.builder.inst_results(call)[0];
                        if insn.spr() == 269 {
                            self.builder.ins().ushr_imm_s(tb, 32)
                        } else {
                            tb
                        }
                    }
                    _ => self.builder.ins().iconst(types::I64, 0),
                };
                self.store_gpr(insn.rt(), val);
                false
            }
            Opcode::Mtspr => {
                self.stats.native_insns += 1;
                let val = self.load_gpr(insn.rt());
                match insn.spr() {
                    1 => {
                        let v32 = self.builder.ins().ireduce(types::I32, val);
                        self.store_xer(v32);
                    }
                    8 => {
                        self.builder
                            .ins()
                            .store(self.mf_trusted, val, self.ctx, ctx_offset::LR);
                    }
                    9 => {
                        self.builder
                            .ins()
                            .store(self.mf_trusted, val, self.ctx, ctx_offset::CTR);
                    }
                    _ => {}
                }
                false
            }
            Opcode::Mftb => {
                self.stats.native_insns += 1;
                let fref = self
                    .module
                    .declare_func_in_func(self.helpers.timebase, self.builder.func);
                let call = self.builder.ins().call(fref, &[self.ctx]);
                let tb = self.builder.inst_results(call)[0];
                let val = if insn.spr() == 269 {
                    self.builder.ins().ushr_imm_s(tb, 32)
                } else {
                    tb
                };
                self.store_gpr(insn.rt(), val);
                false
            }
            Opcode::Isync
            | Opcode::Sync
            | Opcode::Eieio
            | Opcode::Mtmsr
            | Opcode::Mtmsrd
            // Traps: the interpreter fallback already discarded their outcome.
            | Opcode::Twi
            | Opcode::Tdi
            | Opcode::Tw
            | Opcode::Td
            | Opcode::Dcbf
            | Opcode::Dcbst
            | Opcode::Dcbt
            | Opcode::Dcbtst
            | Opcode::Dcbi
            | Opcode::Icbi => {
                self.stats.native_insns += 1;
                false
            }

            // =========================================================================
            // Big-endian integer loads & stores (Step 4.2)
            // =========================================================================
            Opcode::Lbz | Opcode::Lbzu | Opcode::Lbzx | Opcode::Lbzux => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Lbz | Opcode::Lbzu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let v8 = self.builder.ins().load(types::I8, self.mf_guest, ptr, 0);
                let v64 = self.builder.ins().uextend(types::I64, v8);
                self.store_gpr(insn.rt(), v64);
                if matches!(insn.opcode, Opcode::Lbzu | Opcode::Lbzux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Lhz | Opcode::Lhzu | Opcode::Lhzx | Opcode::Lhzux => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Lhz | Opcode::Lhzu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let raw = self.builder.ins().load(types::I16, self.mf_guest, ptr, 0);
                let v16 = self.builder.ins().bswap(raw);
                let v64 = self.builder.ins().uextend(types::I64, v16);
                self.store_gpr(insn.rt(), v64);
                if matches!(insn.opcode, Opcode::Lhzu | Opcode::Lhzux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Lha | Opcode::Lhau | Opcode::Lhax | Opcode::Lhaux => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Lha | Opcode::Lhau) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let raw = self.builder.ins().load(types::I16, self.mf_guest, ptr, 0);
                let v16 = self.builder.ins().bswap(raw);
                let v64 = self.builder.ins().sextend(types::I64, v16);
                self.store_gpr(insn.rt(), v64);
                if matches!(insn.opcode, Opcode::Lhau | Opcode::Lhaux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Lwz | Opcode::Lwzu | Opcode::Lwzx | Opcode::Lwzux | Opcode::Lwbrx => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Lwz | Opcode::Lwzu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let v32 = self.load_guest_be32_mmio(ea, insn.opcode == Opcode::Lwbrx);
                let v64 = self.builder.ins().uextend(types::I64, v32);
                self.store_gpr(insn.rt(), v64);
                if matches!(insn.opcode, Opcode::Lwzu | Opcode::Lwzux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Lwa | Opcode::Lwax | Opcode::Lwaux => {
                self.stats.native_insns += 1;
                let ea = if insn.opcode == Opcode::Lwa {
                    self.ea_ds(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let raw = self.builder.ins().load(types::I32, self.mf_guest, ptr, 0);
                let v32 = self.builder.ins().bswap(raw);
                let v64 = self.builder.ins().sextend(types::I64, v32);
                self.store_gpr(insn.rt(), v64);
                if insn.opcode == Opcode::Lwaux {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Ld | Opcode::Ldu | Opcode::Ldx | Opcode::Ldux | Opcode::Ldbrx => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Ld | Opcode::Ldu) {
                    self.ea_ds(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let raw = self.builder.ins().load(types::I64, self.mf_guest, ptr, 0);
                let v64 = if insn.opcode == Opcode::Ldbrx {
                    raw
                } else {
                    self.builder.ins().bswap(raw)
                };
                self.store_gpr(insn.rt(), v64);
                if matches!(insn.opcode, Opcode::Ldu | Opcode::Ldux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Lhbrx => {
                self.stats.native_insns += 1;
                let ea = self.ea_x(insn);
                let ptr = self.guest_ptr(ea);
                let v16 = self.builder.ins().load(types::I16, self.mf_guest, ptr, 0);
                let v64 = self.builder.ins().uextend(types::I64, v16);
                self.store_gpr(insn.rt(), v64);
                false
            }
            Opcode::Stb | Opcode::Stbu | Opcode::Stbx | Opcode::Stbux => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Stb | Opcode::Stbu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let v = self.load_gpr(insn.rt());
                let v8 = self.builder.ins().ireduce(types::I8, v);
                self.builder.ins().store(self.mf_guest, v8, ptr, 0);
                if matches!(insn.opcode, Opcode::Stbu | Opcode::Stbux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Sth | Opcode::Sthu | Opcode::Sthx | Opcode::Sthux | Opcode::Sthbrx => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Sth | Opcode::Sthu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let v = self.load_gpr(insn.rt());
                let v16 = self.builder.ins().ireduce(types::I16, v);
                let sv = if insn.opcode == Opcode::Sthbrx {
                    v16
                } else {
                    self.builder.ins().bswap(v16)
                };
                self.builder.ins().store(self.mf_guest, sv, ptr, 0);
                if matches!(insn.opcode, Opcode::Sthu | Opcode::Sthux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Stw | Opcode::Stwu | Opcode::Stwx | Opcode::Stwux | Opcode::Stwbrx => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Stw | Opcode::Stwu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let v = self.load_gpr(insn.rt());
                let v32 = self.builder.ins().ireduce(types::I32, v);
                self.store_guest_be32_mmio(ea, v32, insn.opcode == Opcode::Stwbrx);
                if matches!(insn.opcode, Opcode::Stwu | Opcode::Stwux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Std | Opcode::Stdu | Opcode::Stdx | Opcode::Stdux | Opcode::Stdbrx => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Std | Opcode::Stdu) {
                    self.ea_ds(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let v = self.load_gpr(insn.rt());
                let sv = if insn.opcode == Opcode::Stdbrx {
                    v
                } else {
                    self.builder.ins().bswap(v)
                };
                self.builder.ins().store(self.mf_guest, sv, ptr, 0);
                if matches!(insn.opcode, Opcode::Stdu | Opcode::Stdux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }

            // =========================================================================
            // Floating-point loads, stores & arithmetic (Step 4.3)
            // =========================================================================
            Opcode::Lfs | Opcode::Lfsu | Opcode::Lfsx | Opcode::Lfsux => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Lfs | Opcode::Lfsu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let raw = self.builder.ins().load(types::I32, self.mf_guest, ptr, 0);
                let sw = self.builder.ins().bswap(raw);
                let f32v = self.builder.ins().bitcast(types::F32, self.mf_guest, sw);
                let f64v = self.builder.ins().fpromote(types::F64, f32v);
                self.store_fpr(insn.rt(), f64v);
                if matches!(insn.opcode, Opcode::Lfsu | Opcode::Lfsux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Lfd | Opcode::Lfdu | Opcode::Lfdx | Opcode::Lfdux => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Lfd | Opcode::Lfdu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let raw = self.builder.ins().load(types::I64, self.mf_guest, ptr, 0);
                let sw = self.builder.ins().bswap(raw);
                let f64v = self.builder.ins().bitcast(types::F64, self.mf_guest, sw);
                self.store_fpr(insn.rt(), f64v);
                if matches!(insn.opcode, Opcode::Lfdu | Opcode::Lfdux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Stfs | Opcode::Stfsu | Opcode::Stfsx | Opcode::Stfsux => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Stfs | Opcode::Stfsu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let f64v = self.load_fpr(insn.rt());
                let f32v = self.builder.ins().fdemote(types::F32, f64v);
                let i32v = self.builder.ins().bitcast(types::I32, self.mf_guest, f32v);
                let sw = self.builder.ins().bswap(i32v);
                self.builder.ins().store(self.mf_guest, sw, ptr, 0);
                if matches!(insn.opcode, Opcode::Stfsu | Opcode::Stfsux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Stfd | Opcode::Stfdu | Opcode::Stfdx | Opcode::Stfdux => {
                self.stats.native_insns += 1;
                let ea = if matches!(insn.opcode, Opcode::Stfd | Opcode::Stfdu) {
                    self.ea_d(insn)
                } else {
                    self.ea_x(insn)
                };
                let ptr = self.guest_ptr(ea);
                let f64v = self.load_fpr(insn.rt());
                let i64v = self.builder.ins().bitcast(types::I64, self.mf_guest, f64v);
                let sw = self.builder.ins().bswap(i64v);
                self.builder.ins().store(self.mf_guest, sw, ptr, 0);
                if matches!(insn.opcode, Opcode::Stfdu | Opcode::Stfdux) {
                    let ea32 = self.builder.ins().ireduce(types::I32, ea);
                    let ea_z = self.builder.ins().uextend(types::I64, ea32);
                    self.store_gpr(insn.ra(), ea_z);
                }
                false
            }
            Opcode::Stfiwx => {
                self.stats.native_insns += 1;
                let ea = self.ea_x(insn);
                let ptr = self.guest_ptr(ea);
                let f64v = self.load_fpr(insn.rt());
                let i64v = self.builder.ins().bitcast(types::I64, self.mf_guest, f64v);
                let low32 = self.builder.ins().ireduce(types::I32, i64v);
                let sw = self.builder.ins().bswap(low32);
                self.builder.ins().store(self.mf_guest, sw, ptr, 0);
                false
            }
            Opcode::Fadds
            | Opcode::Fadd
            | Opcode::Fsubs
            | Opcode::Fsub
            | Opcode::Fdivs
            | Opcode::Fdiv => {
                self.stats.native_insns += 1;
                let a = self.load_fpr(insn.ra());
                let b = self.load_fpr(insn.rb());
                let r = match insn.opcode {
                    Opcode::Fadds | Opcode::Fadd => self.builder.ins().fadd(a, b),
                    Opcode::Fsubs | Opcode::Fsub => self.builder.ins().fsub(a, b),
                    _ => self.builder.ins().fdiv(a, b),
                };
                let out = if matches!(insn.opcode, Opcode::Fadds | Opcode::Fsubs | Opcode::Fdivs) {
                    let f32v = self.builder.ins().fdemote(types::F32, r);
                    self.builder.ins().fpromote(types::F64, f32v)
                } else {
                    r
                };
                self.store_fpr(insn.rt(), out);
                false
            }
            Opcode::Fmuls | Opcode::Fmul => {
                self.stats.native_insns += 1;
                let a = self.load_fpr(insn.ra());
                let c = self.load_fpr(insn.fc());
                let r = self.builder.ins().fmul(a, c);
                let out = if insn.opcode == Opcode::Fmuls {
                    let f32v = self.builder.ins().fdemote(types::F32, r);
                    self.builder.ins().fpromote(types::F64, f32v)
                } else {
                    r
                };
                self.store_fpr(insn.rt(), out);
                false
            }
            Opcode::Fsqrts | Opcode::Fsqrt => {
                self.stats.native_insns += 1;
                let b = self.load_fpr(insn.rb());
                let r = self.builder.ins().sqrt(b);
                let out = if insn.opcode == Opcode::Fsqrts {
                    let f32v = self.builder.ins().fdemote(types::F32, r);
                    self.builder.ins().fpromote(types::F64, f32v)
                } else {
                    r
                };
                self.store_fpr(insn.rt(), out);
                false
            }
            Opcode::Fmadds
            | Opcode::Fmadd
            | Opcode::Fmsubs
            | Opcode::Fmsub
            | Opcode::Fnmadds
            | Opcode::Fnmadd
            | Opcode::Fnmsubs
            | Opcode::Fnmsub => {
                self.stats.native_insns += 1;
                let a = self.load_fpr(insn.ra());
                let b = self.load_fpr(insn.rb());
                let c = self.load_fpr(insn.fc());
                let prod = self.builder.ins().fmul(a, c);
                let acc = match insn.opcode {
                    Opcode::Fmadds | Opcode::Fmadd | Opcode::Fnmadds | Opcode::Fnmadd => {
                        self.builder.ins().fadd(prod, b)
                    }
                    _ => self.builder.ins().fsub(prod, b),
                };
                let signed = match insn.opcode {
                    Opcode::Fnmadds | Opcode::Fnmadd | Opcode::Fnmsubs | Opcode::Fnmsub => {
                        self.builder.ins().fneg(acc)
                    }
                    _ => acc,
                };
                let out = if matches!(
                    insn.opcode,
                    Opcode::Fmadds | Opcode::Fmsubs | Opcode::Fnmadds | Opcode::Fnmsubs
                ) {
                    let f32v = self.builder.ins().fdemote(types::F32, signed);
                    self.builder.ins().fpromote(types::F64, f32v)
                } else {
                    signed
                };
                self.store_fpr(insn.rt(), out);
                false
            }
            Opcode::Fsel => {
                self.stats.native_insns += 1;
                let a = self.load_fpr(insn.ra());
                let b = self.load_fpr(insn.rb());
                let c = self.load_fpr(insn.fc());
                let zero = self.builder.ins().f64const(0.0);
                let ge = self
                    .builder
                    .ins()
                    .fcmp(FloatCC::GreaterThanOrEqual, a, zero);
                let out = self.builder.ins().select(ge, c, b);
                self.store_fpr(insn.rt(), out);
                false
            }
            Opcode::Frsp => {
                self.stats.native_insns += 1;
                let b = self.load_fpr(insn.rb());
                let f32v = self.builder.ins().fdemote(types::F32, b);
                let f64v = self.builder.ins().fpromote(types::F64, f32v);
                self.store_fpr(insn.rt(), f64v);
                false
            }
            Opcode::Fneg => {
                self.stats.native_insns += 1;
                let b = self.load_fpr(insn.rb());
                let r = self.builder.ins().fneg(b);
                self.store_fpr(insn.rt(), r);
                false
            }
            Opcode::Fabs => {
                self.stats.native_insns += 1;
                let b = self.load_fpr(insn.rb());
                let r = self.builder.ins().fabs(b);
                self.store_fpr(insn.rt(), r);
                false
            }
            Opcode::Fnabs => {
                self.stats.native_insns += 1;
                let b = self.load_fpr(insn.rb());
                let a = self.builder.ins().fabs(b);
                let r = self.builder.ins().fneg(a);
                self.store_fpr(insn.rt(), r);
                false
            }
            Opcode::Fmr => {
                self.stats.native_insns += 1;
                let b = self.load_fpr(insn.rb());
                self.store_fpr(insn.rt(), b);
                false
            }
            Opcode::Fcmpu | Opcode::Fcmpo => {
                self.stats.native_insns += 1;
                let a = self.load_fpr(insn.ra());
                let b = self.load_fpr(insn.rb());
                let lt = self.builder.ins().fcmp(FloatCC::LessThan, a, b);
                let gt = self.builder.ins().fcmp(FloatCC::GreaterThan, a, b);
                let eq = self.builder.ins().fcmp(FloatCC::Equal, a, b);
                let un = self.builder.ins().fcmp(FloatCC::Unordered, a, b);
                let lt32 = self.builder.ins().uextend(types::I32, lt);
                let gt32 = self.builder.ins().uextend(types::I32, gt);
                let eq32 = self.builder.ins().uextend(types::I32, eq);
                let un32 = self.builder.ins().uextend(types::I32, un);
                let b3 = self.builder.ins().ishl_imm_s(lt32, 3);
                let b2 = self.builder.ins().ishl_imm_s(gt32, 2);
                let b1 = self.builder.ins().ishl_imm_s(eq32, 1);
                let t0 = self.builder.ins().bor(b3, b2);
                let t1 = self.builder.ins().bor(b1, un32);
                let bits = self.builder.ins().bor(t0, t1);
                self.set_cr_field_bits(insn.crfd(), bits);
                false
            }
            Opcode::Fcfid => {
                self.stats.native_insns += 1;
                let b = self.load_fpr(insn.rb());
                let bi = self.builder.ins().bitcast(types::I64, self.mf_guest, b);
                let f = self.builder.ins().fcvt_from_sint(types::F64, bi);
                self.store_fpr(insn.rt(), f);
                false
            }
            Opcode::Fctiw | Opcode::Fctiwz | Opcode::Fctid | Opcode::Fctidz => {
                self.stats.native_insns += 1;
                let b = self.load_fpr(insn.rb());
                // shortcut: the non-z forms round to nearest even, ignoring FPSCR[RN] (as the interpreter does).
                let r = if matches!(insn.opcode, Opcode::Fctiwz | Opcode::Fctidz) {
                    self.builder.ins().trunc(b)
                } else {
                    self.builder.ins().nearest(b)
                };
                let nan = self.builder.ins().fcmp(FloatCC::Unordered, b, b);
                let bits = if matches!(insn.opcode, Opcode::Fctiw | Opcode::Fctiwz) {
                    let iv = self.builder.ins().fcvt_to_sint_sat(types::I32, r);
                    let min = self.builder.ins().iconst(types::I32, i64::from(i32::MIN));
                    let iv = self.builder.ins().select(nan, min, iv);
                    self.builder.ins().uextend(types::I64, iv)
                } else {
                    let iv = self.builder.ins().fcvt_to_sint_sat(types::I64, r);
                    let min = self.builder.ins().iconst(types::I64, i64::MIN);
                    self.builder.ins().select(nan, min, iv)
                };
                let f = self.builder.ins().bitcast(types::F64, self.mf_guest, bits);
                self.store_fpr(insn.rt(), f);
                false
            }

            // =========================================================================
            // Hot VMX128 native paths (Step 4.3)
            // =========================================================================
            Opcode::Lvx | Opcode::Lvxl | Opcode::Lvx128 | Opcode::Lvxl128 => {
                self.stats.native_insns += 1;
                let ea = self.ea_x(insn);
                let aligned = self.builder.ins().band_imm_s(ea, !0xFi64);
                let ptr = self.guest_ptr(aligned);
                let dst = if insn.opcode.is_vmx128() {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                for lane in 0..4i32 {
                    let raw = self
                        .builder
                        .ins()
                        .load(types::I32, self.mf_guest, ptr, lane * 4);
                    let sw = self.builder.ins().bswap(raw);
                    self.store_vr_lane(dst, lane, sw);
                }
                false
            }
            Opcode::Stvx | Opcode::Stvxl | Opcode::Stvx128 | Opcode::Stvxl128 => {
                self.stats.native_insns += 1;
                let ea = self.ea_x(insn);
                let aligned = self.builder.ins().band_imm_s(ea, !0xFi64);
                let ptr = self.guest_ptr(aligned);
                let src = if insn.opcode.is_vmx128() {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                for lane in 0..4i32 {
                    let v = self.load_vr_lane(src, lane);
                    let sw = self.builder.ins().bswap(v);
                    self.builder.ins().store(self.mf_guest, sw, ptr, lane * 4);
                }
                false
            }
            Opcode::Vaddfp
            | Opcode::Vaddfp128
            | Opcode::Vsubfp
            | Opcode::Vsubfp128
            | Opcode::Vmulfp128 => {
                self.stats.native_insns += 1;
                let (d, a, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.va128(), insn.vb128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb())
                };
                let va = self.load_vr_f32(a);
                let vb = self.load_vr_f32(b);
                let mut out = [va[0]; 4];
                for i in 0..4 {
                    out[i] = match insn.opcode {
                        Opcode::Vaddfp | Opcode::Vaddfp128 => self.builder.ins().fadd(va[i], vb[i]),
                        Opcode::Vsubfp | Opcode::Vsubfp128 => self.builder.ins().fsub(va[i], vb[i]),
                        _ => self.builder.ins().fmul(va[i], vb[i]),
                    };
                }
                self.store_vr_f32(d, out);
                false
            }
            Opcode::Vmaddfp128 | Opcode::Vmaddcfp128 | Opcode::Vnmsubfp128 => {
                self.stats.native_insns += 1;
                let d = insn.vd128();
                let va = self.load_vr_f32(insn.va128());
                let vb = self.load_vr_f32(insn.vb128());
                let vd = self.load_vr_f32(d);
                let mut out = [va[0]; 4];
                for i in 0..4 {
                    out[i] = match insn.opcode {
                        Opcode::Vmaddfp128 => {
                            let p = self.builder.ins().fmul(va[i], vb[i]);
                            self.builder.ins().fadd(p, vd[i])
                        }
                        Opcode::Vmaddcfp128 => {
                            let p = self.builder.ins().fmul(va[i], vd[i]);
                            self.builder.ins().fadd(p, vb[i])
                        }
                        _ => {
                            let p = self.builder.ins().fmul(va[i], vd[i]);
                            let diff = self.builder.ins().fsub(p, vb[i]);
                            self.builder.ins().fneg(diff)
                        }
                    };
                }
                self.store_vr_f32(d, out);
                false
            }
            Opcode::Vmsum3fp128 | Opcode::Vmsum4fp128 => {
                self.stats.native_insns += 1;
                let va = self.load_vr_f32(insn.va128());
                let vb = self.load_vr_f32(insn.vb128());
                let p0 = self.builder.ins().fmul(va[0], vb[0]);
                let p1 = self.builder.ins().fmul(va[1], vb[1]);
                let p2 = self.builder.ins().fmul(va[2], vb[2]);
                let s01 = self.builder.ins().fadd(p0, p1);
                let mut sum = self.builder.ins().fadd(s01, p2);
                if insn.opcode == Opcode::Vmsum4fp128 {
                    let p3 = self.builder.ins().fmul(va[3], vb[3]);
                    sum = self.builder.ins().fadd(sum, p3);
                }
                self.store_vr_f32(insn.vd128(), [sum, sum, sum, sum]);
                false
            }
            Opcode::Vand
            | Opcode::Vand128
            | Opcode::Vandc
            | Opcode::Vandc128
            | Opcode::Vor
            | Opcode::Vor128
            | Opcode::Vxor
            | Opcode::Vxor128
            | Opcode::Vnor
            | Opcode::Vnor128 => {
                self.stats.native_insns += 1;
                let (d, a, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.va128(), insn.vb128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb())
                };
                for lane in 0..4i32 {
                    let va = self.load_vr_lane(a, lane);
                    let vb = self.load_vr_lane(b, lane);
                    let r = match insn.opcode {
                        Opcode::Vand | Opcode::Vand128 => self.builder.ins().band(va, vb),
                        Opcode::Vandc | Opcode::Vandc128 => self.builder.ins().band_not(va, vb),
                        Opcode::Vor | Opcode::Vor128 => self.builder.ins().bor(va, vb),
                        Opcode::Vxor | Opcode::Vxor128 => self.builder.ins().bxor(va, vb),
                        _ => {
                            let t = self.builder.ins().bor(va, vb);
                            self.builder.ins().bnot(t)
                        }
                    };
                    self.store_vr_lane(d, lane, r);
                }
                false
            }
            Opcode::Vspltw | Opcode::Vspltw128 => {
                self.stats.native_insns += 1;
                let (d, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.vb128())
                } else {
                    (insn.rt(), insn.rb())
                };
                let lane = self.load_vr_lane(b, i32::from(insn.ra() & 3));
                for out_lane in 0..4i32 {
                    self.store_vr_lane(d, out_lane, lane);
                }
                false
            }
            Opcode::Vspltisw | Opcode::Vspltisw128 => {
                self.stats.native_insns += 1;
                let d = if insn.opcode.is_vmx128() {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                let v = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(insn.simm5()));
                for out_lane in 0..4i32 {
                    self.store_vr_lane(d, out_lane, v);
                }
                false
            }
            Opcode::Vpermwi128 => {
                self.stats.native_insns += 1;
                let perm = insn.vperm_imm();
                let b = insn.vb128();
                let lanes = [
                    self.load_vr_lane(b, 0),
                    self.load_vr_lane(b, 1),
                    self.load_vr_lane(b, 2),
                    self.load_vr_lane(b, 3),
                ];
                let d = insn.vd128();
                self.store_vr_lane(d, 0, lanes[((perm >> 6) & 3) as usize]);
                self.store_vr_lane(d, 1, lanes[((perm >> 4) & 3) as usize]);
                self.store_vr_lane(d, 2, lanes[((perm >> 2) & 3) as usize]);
                self.store_vr_lane(d, 3, lanes[(perm & 3) as usize]);
                false
            }
            Opcode::Vsldoi | Opcode::Vsldoi128 => {
                self.stats.native_insns += 1;
                let (d, a, b, sh) = if insn.opcode == Opcode::Vsldoi128 {
                    (
                        insn.vd128(),
                        insn.va128(),
                        insn.vb128(),
                        insn.vsldoi128_sh(),
                    )
                } else {
                    (insn.rt(), insn.ra(), insn.rb(), insn.fc() & 0xF)
                };
                // Word `j` of the 8-word concatenation a:b.
                let word = |s: &mut Self, j: i32| {
                    if j < 4 {
                        s.load_vr_lane(a, j)
                    } else {
                        s.load_vr_lane(b, j - 4)
                    }
                };
                let (q, r) = (i32::from(sh / 4), i64::from(sh % 4) * 8);
                let mut out = Vec::with_capacity(4);
                for i in 0..4 {
                    let hi = word(self, i + q);
                    out.push(if r == 0 {
                        hi
                    } else {
                        let lo = word(self, i + q + 1);
                        let hi = self.builder.ins().ishl_imm_s(hi, r);
                        let lo = self.builder.ins().ushr_imm_s(lo, 32 - r);
                        self.builder.ins().bor(hi, lo)
                    });
                }
                for (lane, v) in (0..).zip(out) {
                    self.store_vr_lane(d, lane, v);
                }
                false
            }
            Opcode::Vmrghw | Opcode::Vmrghw128 | Opcode::Vmrglw | Opcode::Vmrglw128 => {
                self.stats.native_insns += 1;
                let (d, a, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.va128(), insn.vb128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb())
                };
                let base = if matches!(insn.opcode, Opcode::Vmrghw | Opcode::Vmrghw128) {
                    0
                } else {
                    2
                };
                let a0 = self.load_vr_lane(a, base);
                let a1 = self.load_vr_lane(a, base + 1);
                let b0 = self.load_vr_lane(b, base);
                let b1 = self.load_vr_lane(b, base + 1);
                for (lane, v) in (0..).zip([a0, b0, a1, b1]) {
                    self.store_vr_lane(d, lane, v);
                }
                false
            }
            Opcode::Lvlx | Opcode::Lvlxl | Opcode::Lvlx128 | Opcode::Lvlxl128 => {
                self.stats.native_insns += 1;
                let d = if insn.opcode.is_vmx128() {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                // The bytes from `ea` to the end of its block, moved to the left end.
                let ea = self.ea_x(insn);
                let block = self.load_guest_block_be(ea);
                let eb = self.builder.ins().band_imm_s(ea, 0xF);
                let bits = self.builder.ins().ishl_imm_s(eb, 3);
                let v = self.builder.ins().ishl(block, bits);
                self.store_vr_i128(d, v);
                false
            }
            Opcode::Lvrx | Opcode::Lvrxl | Opcode::Lvrx128 | Opcode::Lvrxl128 => {
                self.stats.native_insns += 1;
                let d = if insn.opcode.is_vmx128() {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                // The bytes of the block before `ea`, moved to the right end. An aligned `ea`
                // gives zero and reads nothing: the next page may not be mapped.
                let ea = self.ea_x(insn);
                let eb = self.builder.ins().band_imm_s(ea, 0xF);
                let load_blk = self.builder.create_block();
                let zero_blk = self.builder.create_block();
                let done = self.builder.create_block();
                self.builder.ins().brif(eb, load_blk, &[], zero_blk, &[]);

                self.builder.switch_to_block(load_blk);
                let block = self.load_guest_block_be(ea);
                let bits = self.builder.ins().ishl_imm_s(eb, 3);
                let full = self.builder.ins().iconst(types::I64, 128);
                let amt = self.builder.ins().isub(full, bits);
                let v = self.builder.ins().ushr(block, amt);
                self.store_vr_i128(d, v);
                self.builder.ins().jump(done, &[]);

                self.builder.switch_to_block(zero_blk);
                let zero = self.builder.ins().iconst(types::I32, 0);
                for lane in 0..4 {
                    self.store_vr_lane(d, lane, zero);
                }
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                false
            }
            Opcode::Stvewx | Opcode::Stvewx128 => {
                self.stats.native_insns += 1;
                let s = if insn.opcode.is_vmx128() {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                // Lane `(ea >> 2) & 3` of the register sits at byte offset `ea & 0xC`.
                let ea = self.ea_x(insn);
                let lane_off = self.builder.ins().band_imm_s(ea, 0xC);
                let p = self.builder.ins().iadd(self.ctx, lane_off);
                let w = self.builder.ins().load(
                    types::I32,
                    self.mf_trusted,
                    p,
                    ctx_offset::vr(s & 127),
                );
                let sw = self.builder.ins().bswap(w);
                let aligned = self.builder.ins().band_imm_s(ea, !3);
                let ptr = self.guest_ptr(aligned);
                self.builder.ins().store(self.mf_guest, sw, ptr, 0);
                false
            }
            Opcode::Vcfsx | Opcode::Vcsxwfp128 => {
                self.stats.native_insns += 1;
                let (d, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.vb128())
                } else {
                    (insn.rt(), insn.rb())
                };
                let scale = 2.0f32.powi(-i32::from(insn.ra()));
                let lanes: [Value; 4] = std::array::from_fn(|i| {
                    let w = self.load_vr_lane(b, i as i32);
                    let f = self.builder.ins().fcvt_from_sint(types::F32, w);
                    if scale == 1.0 {
                        f
                    } else {
                        let s = self.builder.ins().f32const(scale);
                        self.builder.ins().fmul(f, s)
                    }
                });
                self.store_vr_f32(d, lanes);
                false
            }
            Opcode::Vctsxs | Opcode::Vcfpsxws128 | Opcode::Vctuxs | Opcode::Vcfpuxws128 => {
                self.stats.native_insns += 1;
                let (d, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.vb128())
                } else {
                    (insn.rt(), insn.rb())
                };
                let signed = matches!(insn.opcode, Opcode::Vctsxs | Opcode::Vcfpsxws128);
                let scale = 2.0f32.powi(i32::from(insn.ra()));
                let vb = self.load_vr_f32(b);
                // Saturating, truncating, NaN to 0: the same as the interpreter's clamp and `as`.
                for (lane, f) in (0..).zip(vb) {
                    let f = if scale == 1.0 {
                        f
                    } else {
                        let s = self.builder.ins().f32const(scale);
                        self.builder.ins().fmul(f, s)
                    };
                    let w = if signed {
                        self.builder.ins().fcvt_to_sint_sat(types::I32, f)
                    } else {
                        self.builder.ins().fcvt_to_uint_sat(types::I32, f)
                    };
                    self.store_vr_lane(d, lane, w);
                }
                false
            }
            Opcode::Vrfin | Opcode::Vrfin128 | Opcode::Vrfim | Opcode::Vrfim128 => {
                self.stats.native_insns += 1;
                let (d, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.vb128())
                } else {
                    (insn.rt(), insn.rb())
                };
                let vb = self.load_vr_f32(b);
                let out = vb.map(|f| {
                    if matches!(insn.opcode, Opcode::Vrfin | Opcode::Vrfin128) {
                        self.builder.ins().nearest(f)
                    } else {
                        self.builder.ins().floor(f)
                    }
                });
                self.store_vr_f32(d, out);
                false
            }
            Opcode::Vmaxfp | Opcode::Vmaxfp128 | Opcode::Vminfp | Opcode::Vminfp128 => {
                self.stats.native_insns += 1;
                let (d, a, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.va128(), insn.vb128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb())
                };
                let cc = if matches!(insn.opcode, Opcode::Vmaxfp | Opcode::Vmaxfp128) {
                    FloatCC::GreaterThan
                } else {
                    FloatCC::LessThan
                };
                let va = self.load_vr_f32(a);
                let vb = self.load_vr_f32(b);
                // Rust's `max`/`min`, as the interpreter does: a NaN operand yields the other one.
                let mut out = va;
                for i in 0..4 {
                    let pick_a = self.builder.ins().fcmp(cc, va[i], vb[i]);
                    let r = self.builder.ins().select(pick_a, va[i], vb[i]);
                    let b_nan = self.builder.ins().fcmp(FloatCC::Unordered, vb[i], vb[i]);
                    out[i] = self.builder.ins().select(b_nan, va[i], r);
                }
                self.store_vr_f32(d, out);
                false
            }
            Opcode::Vmaddfp => {
                self.stats.native_insns += 1;
                let va = self.load_vr_f32(insn.ra());
                let vb = self.load_vr_f32(insn.rb());
                let vc = self.load_vr_f32(insn.fc());
                let mut out = va;
                for i in 0..4 {
                    let p = self.builder.ins().fmul(va[i], vc[i]);
                    out[i] = self.builder.ins().fadd(p, vb[i]);
                }
                self.store_vr_f32(insn.rt(), out);
                false
            }
            Opcode::Vaddsws | Opcode::Vsubsws => {
                self.stats.native_insns += 1;
                let mut out = Vec::with_capacity(4);
                for lane in 0..4 {
                    let a = self.load_vr_lane(insn.ra(), lane);
                    let b = self.load_vr_lane(insn.rb(), lane);
                    let a = self.builder.ins().sextend(types::I64, a);
                    let b = self.builder.ins().sextend(types::I64, b);
                    let s = if insn.opcode == Opcode::Vaddsws {
                        self.builder.ins().iadd(a, b)
                    } else {
                        self.builder.ins().isub(a, b)
                    };
                    let hi = self.builder.ins().iconst(types::I64, i64::from(i32::MAX));
                    let lo = self.builder.ins().iconst(types::I64, i64::from(i32::MIN));
                    let s = self.builder.ins().smin(s, hi);
                    let s = self.builder.ins().smax(s, lo);
                    out.push(self.builder.ins().ireduce(types::I32, s));
                }
                for (lane, v) in (0..).zip(out) {
                    self.store_vr_lane(insn.rt(), lane, v);
                }
                false
            }
            Opcode::Vsububs
            | Opcode::Vaddsbs
            | Opcode::Vsubsbs
            | Opcode::Vaddubs
            | Opcode::Vaddubm
            | Opcode::Vmaxub
            | Opcode::Vaddshs => {
                self.stats.native_insns += 1;
                // Lane-wise: the SIMD byte order does not matter.
                let ty = if insn.opcode == Opcode::Vaddshs {
                    types::I16X8
                } else {
                    types::I8X16
                };
                let a = self.load_vr_vec(insn.ra(), ty);
                let b = self.load_vr_vec(insn.rb(), ty);
                let r = match insn.opcode {
                    Opcode::Vsububs => self.builder.ins().usub_sat(a, b),
                    Opcode::Vsubsbs => self.builder.ins().ssub_sat(a, b),
                    Opcode::Vaddubs => self.builder.ins().uadd_sat(a, b),
                    Opcode::Vaddubm => self.builder.ins().iadd(a, b),
                    Opcode::Vmaxub => self.builder.ins().umax(a, b),
                    _ => self.builder.ins().sadd_sat(a, b),
                };
                self.store_vr_vec(insn.rt(), r);
                false
            }
            Opcode::Vmrghb | Opcode::Vmrglb => {
                self.stats.native_insns += 1;
                let base = if insn.opcode == Opcode::Vmrghb { 0 } else { 8 };
                let a = self.load_vr_vec(insn.ra(), types::I8X16);
                let b = self.load_vr_vec(insn.rb(), types::I8X16);
                // Big-endian byte k is a[base + k/2] for even k, b[base + k/2] for odd k.
                let r = self.shuffle_bytes(a, b, |m| {
                    let k = m ^ 3;
                    ((base + k / 2) ^ 3) + 16 * (k % 2)
                });
                self.store_vr_vec(insn.rt(), r);
                false
            }
            Opcode::Vupkhsb | Opcode::Vupkhsb128 | Opcode::Vupklsb | Opcode::Vupklsb128 => {
                self.stats.native_insns += 1;
                let (d, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.vb128())
                } else {
                    (insn.rt(), insn.rb())
                };
                let base = if matches!(insn.opcode, Opcode::Vupkhsb | Opcode::Vupkhsb128) {
                    0
                } else {
                    8
                };
                let v = self.load_vr_vec(b, types::I8X16);
                // SIMD halfword n is big-endian halfword n ^ 1, from big-endian byte (n ^ 1) + base.
                let x = self.shuffle_bytes(v, v, |n| ((n ^ 1) + base) ^ 3);
                let r = self.builder.ins().swiden_low(x);
                self.store_vr_vec(d, r);
                false
            }
            Opcode::Vupkhsh | Opcode::Vupkhsh128 | Opcode::Vupklsh | Opcode::Vupklsh128 => {
                self.stats.native_insns += 1;
                let (d, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.vb128())
                } else {
                    (insn.rt(), insn.rb())
                };
                let first = if matches!(insn.opcode, Opcode::Vupkhsh | Opcode::Vupkhsh128) {
                    0
                } else {
                    2
                };
                let words = [self.load_vr_lane(b, first), self.load_vr_lane(b, first + 1)];
                let mut out = Vec::with_capacity(4);
                for w in words {
                    out.push(self.builder.ins().sshr_imm_s(w, 16));
                    let low = self.builder.ins().ishl_imm_s(w, 16);
                    out.push(self.builder.ins().sshr_imm_s(low, 16));
                }
                for (lane, v) in (0..).zip(out) {
                    self.store_vr_lane(d, lane, v);
                }
                false
            }
            Opcode::Vpkuwus | Opcode::Vpkuwus128 => {
                self.stats.native_insns += 1;
                let (d, a, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.va128(), insn.vb128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb())
                };
                let max = self.builder.ins().iconst(types::I32, 0xFFFF);
                let mut out = Vec::with_capacity(4);
                for (src, first) in [(a, 0), (a, 2), (b, 0), (b, 2)] {
                    let hi = self.load_vr_lane(src, first);
                    let lo = self.load_vr_lane(src, first + 1);
                    let hi = self.builder.ins().umin(hi, max);
                    let lo = self.builder.ins().umin(lo, max);
                    let hi = self.builder.ins().ishl_imm_s(hi, 16);
                    out.push(self.builder.ins().bor(hi, lo));
                }
                for (lane, v) in (0..).zip(out) {
                    self.store_vr_lane(d, lane, v);
                }
                false
            }
            Opcode::Vpkuhus | Opcode::Vpkuhus128 => {
                self.stats.native_insns += 1;
                let (d, a, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.va128(), insn.vb128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb())
                };
                let va = self.load_vr_vec(a, types::I16X8);
                let vb = self.load_vr_vec(b, types::I16X8);
                let c255 = self.builder.ins().iconst(types::I16, 255);
                let c255 = self.builder.ins().splat(types::I16X8, c255);
                let va = self.builder.ins().umin(va, c255);
                let vb = self.builder.ins().umin(vb, c255);
                let p = self.builder.ins().unarrow(va, vb);
                // `unarrow` keeps SIMD halfword order; big-endian byte k needs halfword k.
                let r = self.shuffle_bytes(p, p, |m| m ^ 2);
                self.store_vr_vec(d, r);
                false
            }
            Opcode::Vrlimi128 => {
                self.stats.native_insns += 1;
                let (d, b) = (insn.vd128(), insn.vb128());
                let (mask, rot) = (insn.ra(), i32::from(insn.vx128_z()));
                let picked: Vec<_> = (0..4)
                    .filter(|i| (mask >> (3 - i)) & 1 != 0)
                    .map(|i| (i, self.load_vr_lane(b, (i + rot) & 3)))
                    .collect();
                for (lane, v) in picked {
                    self.store_vr_lane(d, lane, v);
                }
                false
            }
            Opcode::Vspltisb | Opcode::Vspltish => {
                self.stats.native_insns += 1;
                let word = if insn.opcode == Opcode::Vspltisb {
                    u32::from(insn.simm5() as i8 as u8) * 0x0101_0101
                } else {
                    u32::from(insn.simm5() as i16 as u16) * 0x0001_0001
                };
                let v = self.builder.ins().iconst(types::I32, i64::from(word));
                for lane in 0..4 {
                    self.store_vr_lane(insn.rt(), lane, v);
                }
                false
            }
            Opcode::Vcmpgtub | Opcode::Vcmpgtsb => {
                self.stats.native_insns += 1;
                let cc = if insn.opcode == Opcode::Vcmpgtub {
                    IntCC::UnsignedGreaterThan
                } else {
                    IntCC::SignedGreaterThan
                };
                let a = self.load_vr_vec(insn.ra(), types::I8X16);
                let b = self.load_vr_vec(insn.rb(), types::I8X16);
                let m = self.builder.ins().icmp(cc, a, b);
                self.store_vr_vec(insn.rt(), m);
                if insn.vc_rc() {
                    // CR6: 0b1000 when every byte compared true, 0b0010 when none did.
                    let all = self.builder.ins().vall_true(m);
                    let any = self.builder.ins().vany_true(m);
                    let all = self.builder.ins().uextend(types::I32, all);
                    let any = self.builder.ins().uextend(types::I32, any);
                    let none = self.builder.ins().bxor_imm_s(any, 1);
                    let t = self.builder.ins().ishl_imm_s(all, 3);
                    let f = self.builder.ins().ishl_imm_s(none, 1);
                    let bits = self.builder.ins().bor(t, f);
                    self.set_cr_field_bits(6, bits);
                }
                false
            }
            Opcode::Vslb
            | Opcode::Vsrb
            | Opcode::Vsrab
            | Opcode::Vslh
            | Opcode::Vsrh
            | Opcode::Vsrah => {
                self.stats.native_insns += 1;
                let (ty, lanes) = if matches!(insn.opcode, Opcode::Vslb | Opcode::Vsrb | Opcode::Vsrab)
                {
                    (types::I8X16, 16)
                } else {
                    (types::I16X8, 8)
                };
                let a = self.load_vr_vec(insn.ra(), ty);
                let b = self.load_vr_vec(insn.rb(), ty);
                // Each element shifts by its own amount, which Cranelift takes modulo the element
                // width, as VMX does.
                let mut r = a;
                for i in 0..lanes {
                    let x = self.builder.ins().extractlane(a, i);
                    let n = self.builder.ins().extractlane(b, i);
                    let y = match insn.opcode {
                        Opcode::Vslb | Opcode::Vslh => self.builder.ins().ishl(x, n),
                        Opcode::Vsrb | Opcode::Vsrh => self.builder.ins().ushr(x, n),
                        _ => self.builder.ins().sshr(x, n),
                    };
                    r = self.builder.ins().insertlane(r, y, i);
                }
                self.store_vr_vec(insn.rt(), r);
                false
            }
            Opcode::Vsraw | Opcode::Vsraw128 => {
                self.stats.native_insns += 1;
                let (d, a, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.va128(), insn.vb128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb())
                };
                let mut out = Vec::with_capacity(4);
                for lane in 0..4 {
                    let x = self.load_vr_lane(a, lane);
                    let n = self.load_vr_lane(b, lane);
                    out.push(self.builder.ins().sshr(x, n));
                }
                for (lane, v) in (0..).zip(out) {
                    self.store_vr_lane(d, lane, v);
                }
                false
            }
            Opcode::Vpkshus | Opcode::Vpkshus128 | Opcode::Vpkshss | Opcode::Vpkshss128 => {
                self.stats.native_insns += 1;
                let (d, a, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.va128(), insn.vb128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb())
                };
                let va = self.load_vr_vec(a, types::I16X8);
                let vb = self.load_vr_vec(b, types::I16X8);
                let p = if matches!(insn.opcode, Opcode::Vpkshus | Opcode::Vpkshus128) {
                    self.builder.ins().unarrow(va, vb)
                } else {
                    self.builder.ins().snarrow(va, vb)
                };
                // Narrowing keeps SIMD halfword order; big-endian byte k needs halfword k.
                let r = self.shuffle_bytes(p, p, |m| m ^ 2);
                self.store_vr_vec(d, r);
                false
            }
            Opcode::Vpkswss | Opcode::Vpkswss128 => {
                self.stats.native_insns += 1;
                let (d, a, b) = if insn.opcode.is_vmx128() {
                    (insn.vd128(), insn.va128(), insn.vb128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb())
                };
                let max = self.builder.ins().iconst(types::I32, 0x7FFF);
                let min = self.builder.ins().iconst(types::I32, i64::from(-0x8000i32 as u32));
                let mut out = Vec::with_capacity(4);
                for (src, first) in [(a, 0), (a, 2), (b, 0), (b, 2)] {
                    let mut half = [max; 2];
                    for (h, lane) in half.iter_mut().zip(first..) {
                        let w = self.load_vr_lane(src, lane);
                        let w = self.builder.ins().smin(w, max);
                        *h = self.builder.ins().smax(w, min);
                    }
                    let hi = self.builder.ins().ishl_imm_s(half[0], 16);
                    let lo = self.builder.ins().band_imm_s(half[1], 0xFFFF);
                    out.push(self.builder.ins().bor(hi, lo));
                }
                for (lane, v) in (0..).zip(out) {
                    self.store_vr_lane(d, lane, v);
                }
                false
            }
            Opcode::Vperm | Opcode::Vperm128 => {
                self.stats.native_insns += 1;
                let (d, a, b, c) = if insn.opcode == Opcode::Vperm128 {
                    (insn.vd128(), insn.va128(), insn.vb128(), insn.vc128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb(), insn.fc())
                };
                let va = self.load_vr_vec(a, types::I8X16);
                let vb = self.load_vr_vec(b, types::I8X16);
                let vc = self.load_vr_vec(c, types::I8X16);
                let splat = |s: &mut Self, n: i64| {
                    let k = s.builder.ins().iconst(types::I8, n);
                    s.builder.ins().splat(types::I8X16, k)
                };
                let (k31, k3, k16) = (splat(self, 31), splat(self, 3), splat(self, 16));
                // SIMD byte m takes big-endian byte c[m] & 31 of a:b, which is SIMD byte
                // (c[m] & 31) ^ 3. `swizzle` gives 0 for indexes past 15.
                let idx = self.builder.ins().band(vc, k31);
                let idx = self.builder.ins().bxor(idx, k3);
                let from_a = self.builder.ins().swizzle(va, idx);
                let idx_b = self.builder.ins().isub(idx, k16);
                let from_b = self.builder.ins().swizzle(vb, idx_b);
                let r = self.builder.ins().bor(from_a, from_b);
                self.store_vr_vec(d, r);
                false
            }
            Opcode::Vsel | Opcode::Vsel128 => {
                self.stats.native_insns += 1;
                // `vsel128` takes its mask from the destination register.
                let (d, a, b, c) = if insn.opcode == Opcode::Vsel128 {
                    (insn.vd128(), insn.va128(), insn.vb128(), insn.vd128())
                } else {
                    (insn.rt(), insn.ra(), insn.rb(), insn.fc())
                };
                let mut out = Vec::with_capacity(4);
                for lane in 0..4 {
                    let x = self.load_vr_lane(a, lane);
                    let y = self.load_vr_lane(b, lane);
                    let m = self.load_vr_lane(c, lane);
                    out.push(self.builder.ins().bitselect(m, y, x));
                }
                for (lane, v) in (0..).zip(out) {
                    self.store_vr_lane(d, lane, v);
                }
                false
            }
            Opcode::Lvsl | Opcode::Lvsl128 | Opcode::Lvsr | Opcode::Lvsr128 => {
                self.stats.native_insns += 1;
                let d = if insn.opcode.is_vmx128() {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                let ea = self.ea_x(insn);
                let ea32 = self.builder.ins().ireduce(types::I32, ea);
                let eb = self.builder.ins().band_imm_s(ea32, 0xF);
                let sh = if matches!(insn.opcode, Opcode::Lvsl | Opcode::Lvsl128) {
                    eb
                } else {
                    let c16 = self.builder.ins().iconst(types::I32, 16);
                    self.builder.ins().isub(c16, eb)
                };
                // Byte k is sh + k; at most 31, so no byte carries into the next.
                let base = self.builder.ins().imul_imm_s(sh, 0x0101_0101);
                for lane in 0..4 {
                    let v = self
                        .builder
                        .ins()
                        .iadd_imm_s(base, 0x0001_0203 + 0x0404_0404 * i64::from(lane));
                    self.store_vr_lane(d, lane, v);
                }
                false
            }
            Opcode::Stvlx | Opcode::Stvlxl | Opcode::Stvlx128 | Opcode::Stvlxl128 => {
                self.stats.native_insns += 1;
                let s = if insn.opcode.is_vmx128() {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                // The register's first 16 - (ea & 15) bytes go from `ea` to the end of its block.
                let ea = self.ea_x(insn);
                let aligned = self.builder.ins().band_imm_s(ea, !0xF);
                let eb = self.builder.ins().band_imm_s(ea, 0xF);
                let v = self.load_vr_i128(s);
                let bits = self.builder.ins().ishl_imm_s(eb, 3);
                let block = self.builder.ins().ushr(v, bits);
                let whole = self.builder.create_block();
                let part = self.builder.create_block();
                let done = self.builder.create_block();
                self.builder.ins().brif(eb, part, &[], whole, &[]);

                self.builder.switch_to_block(whole);
                let (lo, hi) = self.builder.ins().isplit(v);
                let hi = self.builder.ins().bswap(hi);
                let lo = self.builder.ins().bswap(lo);
                let ptr = self.guest_ptr(aligned);
                self.builder.ins().store(self.mf_guest, hi, ptr, 0);
                self.builder.ins().store(self.mf_guest, lo, ptr, 8);
                self.builder.ins().jump(done, &[]);

                // Naturally aligned pieces from `eb` up to 16.
                self.builder.switch_to_block(part);
                let mut p = eb;
                for size in [1, 2, 4, 8] {
                    let cond = self.builder.ins().band_imm_s(p, size);
                    p = self.store_block_chunk(aligned, block, p, size, cond);
                }
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                false
            }
            Opcode::Stvrx | Opcode::Stvrxl | Opcode::Stvrx128 | Opcode::Stvrxl128 => {
                self.stats.native_insns += 1;
                let s = if insn.opcode.is_vmx128() {
                    insn.vd128()
                } else {
                    insn.rt()
                };
                // The register's last ea & 15 bytes go to the start of the block; an aligned
                // `ea` stores nothing.
                let ea = self.ea_x(insn);
                let aligned = self.builder.ins().band_imm_s(ea, !0xF);
                let eb = self.builder.ins().band_imm_s(ea, 0xF);
                let v = self.load_vr_i128(s);
                let parts = self.builder.create_block();
                let done = self.builder.create_block();
                self.builder.ins().brif(eb, parts, &[], done, &[]);

                self.builder.switch_to_block(parts);
                let bits = self.builder.ins().ishl_imm_s(eb, 3);
                let full = self.builder.ins().iconst(types::I64, 128);
                let amt = self.builder.ins().isub(full, bits);
                let block = self.builder.ins().ishl(v, amt);
                let mut p = self.builder.ins().iconst(types::I64, 0);
                for size in [8, 4, 2, 1] {
                    let cond = self.builder.ins().band_imm_s(eb, size);
                    p = self.store_block_chunk(aligned, block, p, size, cond);
                }
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                false
            }

            // =========================================================================
            // All remaining rare/complex instructions: exact C-ABI fallback to xenrust-cpu
            // =========================================================================
            _ => {
                let _ = self.func;
                self.emit_fallback(pc, insn.raw);
                false
            }
        }
    }
}
