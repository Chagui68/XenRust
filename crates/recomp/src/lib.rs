//! Static PowerPC-to-x86-64 recompiler for XenRust using Cranelift (`cranelift-object`).

pub mod compiler;
pub mod translate;

pub use compiler::{
    CompileReport, RecompError, RecompileOptions, compile_to_object_bytes, compile_to_object_file,
    declare_runtime_helpers, import_library_id,
};
pub use translate::{
    RuntimeHelpers, TranslateStats, translate_function, translate_hook_stub, translate_import_thunk,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use cranelift_codegen::Context;
    use cranelift_codegen::ir::{AbiParam, Signature, types};
    use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
    use cranelift_jit::{JITBuilder, JITModule};
    use cranelift_module::{Linkage, Module};

    use xenrust_cpu::{CpuContext, GuestMemory, NoopHooks, run_until, xenrust_exec_fallback};
    use xenrust_ppc::{FunctionInfo, analyze_binary};
    use xenrust_xex::XexImage;

    unsafe extern "C" fn test_call_indirect(_ctx: *mut CpuContext, _target: u32) {}
    unsafe extern "C" fn test_call_import(_ctx: *mut CpuContext, _lib: u32, _ord: u32) {}
    unsafe extern "C" fn test_call_hook(_ctx: *mut CpuContext, _hook: u32) {}
    unsafe extern "C" fn test_mmio_read32(_ctx: *mut CpuContext, _addr: u32) -> u32 {
        0x1234_5678
    }
    unsafe extern "C" fn test_mmio_write32(_ctx: *mut CpuContext, _addr: u32, _val: u32) {}
    unsafe extern "C" fn test_timebase(_ctx: *mut CpuContext) -> u64 {
        0x0000_0001_0000_0042
    }

    /// Runs a PowerPC function BOTH through `xenrust-cpu`'s reference interpreter AND through
    /// Cranelift native x86-64 machine code, asserting bit-identical CPU and memory results.
    fn assert_matches_interpreter(words: &[u32], init_ctx: impl Fn(&mut CpuContext, &GuestMemory)) {
        let code_addr = 0x8200_0000u32;
        let data_addr = 0x8201_0000u32;
        let mut code_bytes = Vec::with_capacity(words.len() * 4);
        for &w in words {
            code_bytes.extend_from_slice(&w.to_be_bytes());
        }

        // 1. Reference interpreter run
        let mem_ref = GuestMemory::new().expect("reserve ref mem");
        mem_ref.commit(code_addr, 0x2_0000).expect("commit ref");
        mem_ref
            .write_bytes(code_addr, &code_bytes)
            .expect("write code");
        let mut ctx_ref = CpuContext::new(mem_ref.base_ptr(), std::ptr::null_mut());
        let stop_lr = 0xFFFF_FFF0u32;
        ctx_ref.lr = u64::from(stop_lr);
        init_ctx(&mut ctx_ref, &mem_ref);
        let mut hooks = NoopHooks {
            tick: 0x0000_0001_0000_0042,
        };
        let _ = run_until(
            &mut ctx_ref,
            &mem_ref,
            &mut hooks,
            code_addr,
            stop_lr,
            10_000,
        );

        // 2. Cranelift native x86-64 run (in-memory test harness using identical IR emitter)
        let mut jb = JITBuilder::new(cranelift_module::default_libcall_names()).unwrap();
        jb.symbol("xenrust_exec_fallback", xenrust_exec_fallback as *const u8);
        jb.symbol("xenrust_call_indirect", test_call_indirect as *const u8);
        jb.symbol("xenrust_call_import", test_call_import as *const u8);
        jb.symbol("xenrust_call_hook", test_call_hook as *const u8);
        jb.symbol("xenrust_mmio_read32", test_mmio_read32 as *const u8);
        jb.symbol("xenrust_mmio_write32", test_mmio_write32 as *const u8);
        jb.symbol("xenrust_timebase", test_timebase as *const u8);
        let mut module = JITModule::new(jb);
        let call_conv = module.isa().default_call_conv();
        let helpers = declare_runtime_helpers(&mut module, call_conv).unwrap();

        let mut sig = Signature::new(call_conv);
        sig.params.push(AbiParam::new(types::I64));
        let fid = module
            .declare_function("sub_test", Linkage::Export, &sig)
            .unwrap();

        let func_info = FunctionInfo {
            start: code_addr,
            end: code_addr + (words.len() as u32) * 4,
            from_pdata: true,
            is_import_thunk: false,
            direct_calls: Vec::new(),
            switch_tables: Vec::new(),
        };
        let mut known = BTreeMap::new();
        known.insert(code_addr, fid);

        let mut cctx = Context::new();
        let mut fb_ctx = FunctionBuilderContext::new();
        cctx.func.signature = sig;
        {
            let mut builder = FunctionBuilder::new(&mut cctx.func, &mut fb_ctx);
            let _ = translate_function(
                &mut module,
                &mut builder,
                &func_info,
                &code_bytes,
                &known,
                helpers,
            );
            builder.finalize(module.target_config());
        }
        module.define_function(fid, &mut cctx).unwrap();
        module.finalize_definitions().unwrap();
        let code_ptr = module.get_finalized_function(fid);
        // SAFETY: `code_ptr` was compiled by Cranelift with `extern "C" fn(*mut CpuContext)`.
        let native_fn: unsafe extern "C" fn(*mut CpuContext) =
            unsafe { std::mem::transmute(code_ptr) };

        let mem_jit = GuestMemory::new().expect("reserve jit mem");
        mem_jit.commit(code_addr, 0x2_0000).expect("commit jit");
        mem_jit
            .write_bytes(code_addr, &code_bytes)
            .expect("write code");
        let mut ctx_jit = CpuContext::new(mem_jit.base_ptr(), std::ptr::null_mut());
        ctx_jit.lr = u64::from(stop_lr);
        init_ctx(&mut ctx_jit, &mem_jit);

        // SAFETY: `ctx_jit` has valid committed guest memory and matches the compiled signature.
        unsafe {
            native_fn(&mut ctx_jit);
        }

        assert_eq!(ctx_jit.r, ctx_ref.r, "GPR mismatch");
        assert_eq!(ctx_jit.cr, ctx_ref.cr, "CR mismatch");
        assert_eq!(ctx_jit.xer, ctx_ref.xer, "XER mismatch");
        assert_eq!(ctx_jit.ctr, ctx_ref.ctr, "CTR mismatch");
        for i in 0..32 {
            assert_eq!(
                ctx_jit.f[i].to_bits(),
                ctx_ref.f[i].to_bits(),
                "FPR f{i} mismatch"
            );
        }
        assert_eq!(ctx_jit.vr, ctx_ref.vr, "VR mismatch");
        assert_eq!(
            mem_jit.read_bytes(data_addr, 64),
            mem_ref.read_bytes(data_addr, 64),
            "guest memory mismatch"
        );
    }

    #[test]
    fn differential_integer_loop_rotate_memory_fpu_and_vmx128() {
        // Compute sum(1..=10) via CTR loop (bdnz), test rlwinm/addic/subf/lwz/stw,
        // FPU fadds/fmuls/fcmpu, and VMX128 lvx128/vaddfp128/vmsum4fp128/stvx128!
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
        let vmsum4fp128 = (5 << 26)
            | ((101 & 0x1F) << 21)
            | (va_lo << 16)
            | (vb_lo << 11)
            | (va_b6 << 10)
            | (0b0111 << 6)
            | (va_b5 << 5)
            | (1 << 4)
            | (((101 >> 5) & 3) << 2)
            | vb_hi;
        let stvx128 = (4 << 26)
            | ((100 & 0x1F) << 21)
            | (6 << 11) // r0 -> base 0, r6 = data_addr
            | (0x1C << 4)
            | (((100 >> 5) & 3) << 2)
            | 3;

        let program: &[u32] = &[
            0x3860_000A, // li r3, 10
            0x7C69_03A6, // mtctr r3
            0x3880_0000, // li r4, 0 (accumulator)
            0x38A0_0001, // li r5, 1 (counter)
            // loop (pc + 16):
            0x7C84_2A14, // add r4, r4, r5
            0x38A5_0001, // addi r5, r5, 1
            0x4200_FFF8, // bdnz -8 (back to add)
            // rlwinm r7, r4, 2, 0, 29  (r7 = r4 << 2 = 220)
            (21 << 26) | (4 << 21) | (7 << 16) | (2 << 11) | (29 << 1),
            // stw r7, 16(r6); lwz r8, 16(r6)
            0x90E6_0010,
            0x8106_0010,
            // fadds f3, f1, f2; fcmpu cr2, f3, f1
            (59 << 26) | (3 << 21) | (1 << 16) | (2 << 11) | (21 << 1),
            (63 << 26) | (2 << 23) | (3 << 16) | (1 << 11),
            // VMX128 math + store
            vaddfp128,
            vmsum4fp128,
            stvx128,
            // mftb r9
            (31 << 26) | (9 << 21) | (12 << 16) | (8 << 11) | (371 << 1),
            0x4E80_0020, // blr
        ];

        assert_matches_interpreter(program, |ctx, _mem| {
            ctx.r[6] = 0x8201_0000;
            ctx.f[1] = 3.5;
            ctx.f[2] = 4.25;
            ctx.set_vr_f32(65, [1.0, 2.0, 3.0, 4.0]);
            ctx.set_vr_f32(34, [5.0, 6.0, 7.0, 8.0]);
        });
    }

    fn jd2015_xex_path() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("XENRUST_XEX") {
            let pb = PathBuf::from(p);
            if pb.exists() {
                return Some(pb);
            }
        }
        let default = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../Native-port/Just Dance 2015/out/extracted/default.xex");
        default.exists().then_some(default)
    }

    /// Verifies Cranelift `cranelift-object` emits a valid Windows x64 COFF `.obj` file
    /// from real Just Dance 2015 functions (entry point + 250 real functions) in seconds.
    #[test]
    fn jd2015_compiles_real_functions_to_coff_object() {
        let Some(xex_path) = jd2015_xex_path() else {
            return;
        };
        let xex = XexImage::load_file(&xex_path).expect("load JD2015 default.xex");
        let analysis = analyze_binary(&xex);
        let opts = RecompileOptions {
            opt_level: "none",
            max_functions: Some(250),
            hook_overrides: BTreeMap::new(),
        };
        let (bytes, report) =
            compile_to_object_bytes(&xex, &analysis, &opts).expect("compile COFF object");

        // Windows x64 COFF machine header starts with 0x8664 (IMAGE_FILE_MACHINE_AMD64) LE.
        assert!(bytes.len() > 4096);
        assert_eq!(&bytes[0..2], &0x8664u16.to_le_bytes());
        assert_eq!(report.functions_compiled, 250);
        let native_pct =
            report.stats.native_insns as f64 / report.stats.total_insns.max(1) as f64 * 100.0;
        eprintln!(
            "JD2015 COFF sample: funcs={}, bytes={}, insns={}, native={:.2}%, fallback={}",
            report.functions_compiled,
            report.object_bytes,
            report.stats.total_insns,
            native_pct,
            report.stats.fallback_insns,
        );
        assert!(
            native_pct > 85.0,
            "expected >85% native Cranelift IR coverage"
        );
    }
}
