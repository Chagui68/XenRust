//! Xbox 360 Xenon guest CPU model, 4 GiB big-endian reserved memory, and reference
//! PowerPC interpreter (including FPU, AltiVec, and VMX128) for XenRust.

pub mod context;
pub mod interp;
pub mod memory;
pub mod vmx;

pub use context::{CpuContext, XER_CA, XER_OV, XER_SO, ctx_offset};
pub use interp::{
    FALLBACK_PROFILE, InterpreterHooks, NoopHooks, StepOutcome, eval_branch_condition,
    fallback_hits, ppc_mask32, ppc_mask64, run_until, step_instruction, xenrust_exec_fallback,
};
pub use memory::{GuestMemory, MMIO_END, MMIO_START, MemoryError};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_offsets_match_layout() {
        assert_eq!(ctx_offset::R, 0);
        assert_eq!(ctx_offset::F, 256);
        assert_eq!(ctx_offset::VR, 512);
        assert_eq!(ctx_offset::gpr(3), 24);
        assert_eq!(ctx_offset::fpr(1), 264);
        assert_eq!(ctx_offset::vr(10), 512 + 160);
    }

    #[test]
    fn guest_memory_big_endian_roundtrip_and_allocations() {
        let mem = GuestMemory::new().expect("reserve 4 GiB");
        let va = mem.alloc_system(0x2000, 0x1000).expect("alloc system");
        mem.write_be_u32(va, 0x1234_5678);
        assert_eq!(mem.read_u8(va), 0x12);
        assert_eq!(mem.read_u8(va + 3), 0x78);
        assert_eq!(mem.read_be_u32(va), 0x1234_5678);
        assert_eq!(mem.read_le_u32(va), 0x7856_3412);

        let phys_va = mem
            .alloc_physical(0x1_0000, 0x1000)
            .expect("alloc physical");
        let pa = GuestMemory::virtual_to_physical(phys_va);
        assert_eq!(mem.physical_to_virtual(pa), phys_va);
        mem.write_be_u64(phys_va, 0xDEAD_BEEF_CAFE_BABE);
        assert_eq!(mem.read_be_u64(phys_va), 0xDEAD_BEEF_CAFE_BABE);

        // Zero-copy 4-lane hash detects any single-byte flip across head, body, and unaligned tail.
        let buf_va = mem.alloc_system(0x2000, 0x1000).expect("alloc hash buf");
        let len = 4111usize; // non-multiple of 32 and 8
        let mut data: Vec<u8> = (0..len).map(|i| ((i * 37 + 11) & 0xFF) as u8).collect();
        mem.write_bytes(buf_va, &data).expect("write data");
        let h0 = mem.hash_bytes_at(buf_va, len);
        assert_eq!(h0, mem.hash_bytes_at(buf_va, len), "deterministic hash");
        for &pos in &[0usize, 17, 1024, len - 9, len - 1] {
            data[pos] ^= 0x01;
            mem.write_u8(buf_va + pos as u32, data[pos]);
            let h1 = mem.hash_bytes_at(buf_va, len);
            assert_ne!(h1, h0, "byte flip at {pos} must change hash");
            data[pos] ^= 0x01;
            mem.write_u8(buf_va + pos as u32, data[pos]);
        }
        assert_eq!(mem.hash_bytes_at(buf_va, len), h0);
    }

    #[test]
    fn interpreter_executes_integer_branch_fpu_and_vmx128() {
        let mem = GuestMemory::new().expect("reserve 4 GiB");
        let code_addr = 0x8200_0000u32;
        let data_addr = 0x8201_0000u32;
        mem.commit(code_addr, 0x2_0000).expect("commit");

        // Program:
        //   li     r3, 10        (addi r3, r0, 10)
        //   li     r4, 32        (addi r4, r0, 32)
        //   add.   r5, r3, r4    (r5 = 42, CR0 = GT)
        //   stw    r5, 0(r6)     (mem[data_addr] = 42 BE)
        //   lwz    r7, 0(r6)     (r7 = 42)
        //   fadds  f3, f1, f2    (f3 = 1.5 + 2.25 = 3.75)
        //   vaddfp128 v100, v65, v34
        //   blr
        let vd_lo = 100u32 & 0x1F;
        let vd_hi = (100u32 >> 5) & 3;
        let va_lo = 65u32 & 0x1F;
        let va_b5 = (65u32 >> 5) & 1;
        let va_b6 = (65u32 >> 6) & 1;
        let vb_lo = 34u32 & 0x1F;
        let vb_hi = (34u32 >> 5) & 3;
        let vaddfp128 = (5 << 26)
            | (vd_lo << 21)
            | (va_lo << 16)
            | (vb_lo << 11)
            | (va_b6 << 10)
            | (va_b5 << 5)
            | (1 << 4)
            | (vd_hi << 2)
            | vb_hi;

        let program: [u32; 8] = [
            0x3860_000A,                                                // li r3, 10
            0x3880_0020,                                                // li r4, 32
            0x7CA3_2215,                                                // add. r5, r3, r4
            0x90A6_0000,                                                // stw r5, 0(r6)
            0x80E6_0000,                                                // lwz r7, 0(r6)
            (59 << 26) | (3 << 21) | (1 << 16) | (2 << 11) | (21 << 1), // fadds f3, f1, f2
            vaddfp128,
            0x4E80_0020, // blr
        ];
        for (i, &w) in program.iter().enumerate() {
            mem.write_be_u32(code_addr + (i as u32) * 4, w);
        }

        let stop_lr = 0xFFFF_FFF0u32;
        let mut ctx = CpuContext::new(mem.base_ptr(), std::ptr::null_mut());
        ctx.r[6] = u64::from(data_addr);
        ctx.f[1] = 1.5;
        ctx.f[2] = 2.25;
        ctx.set_vr_f32(65, [1.0, 2.0, 3.0, 4.0]);
        ctx.set_vr_f32(34, [10.0, 20.0, 30.0, 40.0]);
        ctx.lr = u64::from(stop_lr);

        let mut hooks = NoopHooks::default();
        let (outcome, steps) = run_until(&mut ctx, &mem, &mut hooks, code_addr, stop_lr, 100);
        assert_eq!(outcome, StepOutcome::Continue(stop_lr));
        assert_eq!(steps, 8);
        assert_eq!(ctx.r[5], 42);
        assert_eq!(ctx.r[7], 42);
        assert_eq!(ctx.cr_field(0), 0b0100); // GT
        assert_eq!(mem.read_be_u32(data_addr), 42);
        assert_eq!(ctx.f[3], 3.75);
        assert_eq!(ctx.vr_f32(100), [11.0, 22.0, 33.0, 44.0]);
    }
}
