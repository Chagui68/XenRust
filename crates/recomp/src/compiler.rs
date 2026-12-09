use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use cranelift_codegen::Context;
use cranelift_codegen::ir::{AbiParam, Signature, types};
use cranelift_codegen::isa::{self, CallConv};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, FuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use target_lexicon::Triple;

use xenrust_ppc::BinaryAnalysis;
use xenrust_xex::XexImage;

use crate::translate::{
    RuntimeHelpers, TranslateStats, translate_function, translate_hook_stub, translate_import_thunk,
};

#[derive(Debug)]
pub enum RecompError {
    Cranelift(String),
    Io(std::io::Error),
}

impl fmt::Display for RecompError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cranelift(e) => write!(f, "Cranelift recompiler error: {e}"),
            Self::Io(e) => write!(f, "recompiler I/O error: {e}"),
        }
    }
}

impl std::error::Error for RecompError {}

impl From<std::io::Error> for RecompError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Configuration for static whole-game object compilation.
#[derive(Debug, Clone)]
pub struct RecompileOptions {
    /// Cranelift optimization level (`"none"`, `"speed"`, `"speed_and_size"`).
    pub opt_level: &'static str,
    /// Optional guest-address limit on how many functions to compile (`None` = entire game).
    pub max_functions: Option<usize>,
    /// Native hook overrides: `guest_func_addr -> hook_id` (e.g., XDK NUI skeleton replacement).
    pub hook_overrides: BTreeMap<u32, u32>,
    /// Functions that report each entry to the runtime (`xenrust_call_hook` with their address).
    pub probes: BTreeSet<u32>,
}

impl Default for RecompileOptions {
    fn default() -> Self {
        Self {
            opt_level: "speed",
            max_functions: None,
            hook_overrides: BTreeMap::new(),
            probes: BTreeSet::new(),
        }
    }
}

/// Summary metrics produced by compiling a XEX2 executable to a native x86-64 COFF `.obj` file.
#[derive(Debug, Clone)]
pub struct CompileReport {
    pub functions_compiled: usize,
    pub import_thunks_compiled: usize,
    pub hooks_installed: usize,
    pub object_bytes: usize,
    pub stats: TranslateStats,
}

/// Maps import library name (`xboxkrnl.exe` -> 0, `xam.xex` -> 1, others -> 2+).
pub fn import_library_id(name: &str) -> u32 {
    if name.eq_ignore_ascii_case("xboxkrnl.exe") {
        0
    } else if name.eq_ignore_ascii_case("xam.xex") {
        1
    } else {
        2
    }
}

/// Declares the standard XenRust runtime helper symbols inside any Cranelift `Module`.
pub fn declare_runtime_helpers<M: Module>(
    module: &mut M,
    call_conv: CallConv,
) -> Result<RuntimeHelpers, RecompError> {
    let mut sig_fallback = Signature::new(call_conv);
    sig_fallback.params.push(AbiParam::new(types::I64));
    sig_fallback.params.push(AbiParam::new(types::I32));
    sig_fallback.params.push(AbiParam::new(types::I32));
    let exec_fallback = module
        .declare_function("xenrust_exec_fallback", Linkage::Import, &sig_fallback)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let mut sig_indirect = Signature::new(call_conv);
    sig_indirect.params.push(AbiParam::new(types::I64));
    sig_indirect.params.push(AbiParam::new(types::I32));
    let call_indirect = module
        .declare_function("xenrust_call_indirect", Linkage::Import, &sig_indirect)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let mut sig_import = Signature::new(call_conv);
    sig_import.params.push(AbiParam::new(types::I64));
    sig_import.params.push(AbiParam::new(types::I32));
    sig_import.params.push(AbiParam::new(types::I32));
    let call_import = module
        .declare_function("xenrust_call_import", Linkage::Import, &sig_import)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let mut sig_hook = Signature::new(call_conv);
    sig_hook.params.push(AbiParam::new(types::I64));
    sig_hook.params.push(AbiParam::new(types::I32));
    let call_hook = module
        .declare_function("xenrust_call_hook", Linkage::Import, &sig_hook)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let mut sig_mmio_r = Signature::new(call_conv);
    sig_mmio_r.params.push(AbiParam::new(types::I64));
    sig_mmio_r.params.push(AbiParam::new(types::I32));
    sig_mmio_r.returns.push(AbiParam::new(types::I32));
    let mmio_read32 = module
        .declare_function("xenrust_mmio_read32", Linkage::Import, &sig_mmio_r)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let mut sig_mmio_w = Signature::new(call_conv);
    sig_mmio_w.params.push(AbiParam::new(types::I64));
    sig_mmio_w.params.push(AbiParam::new(types::I32));
    sig_mmio_w.params.push(AbiParam::new(types::I32));
    let mmio_write32 = module
        .declare_function("xenrust_mmio_write32", Linkage::Import, &sig_mmio_w)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let mut sig_tb = Signature::new(call_conv);
    sig_tb.params.push(AbiParam::new(types::I64));
    sig_tb.returns.push(AbiParam::new(types::I64));
    let timebase = module
        .declare_function("xenrust_timebase", Linkage::Import, &sig_tb)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    Ok(RuntimeHelpers {
        exec_fallback,
        call_indirect,
        call_import,
        call_hook,
        mmio_read32,
        mmio_write32,
        timebase,
    })
}

/// Compiles all discovered functions of `xex` into a native x86-64 COFF object byte buffer,
/// including an embedded sorted `XENRUST_FUNC_TABLE` relocation table for O(log N) indirect calls.
pub fn compile_to_object_bytes(
    xex: &XexImage,
    analysis: &BinaryAnalysis,
    opts: &RecompileOptions,
) -> Result<(Vec<u8>, CompileReport), RecompError> {
    let mut flag_builder = settings::builder();
    flag_builder
        .set("opt_level", opts.opt_level)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;
    let mut isa_builder =
        isa::lookup(Triple::host()).map_err(|e| RecompError::Cranelift(e.to_string()))?;
    // x86-64-v2 (SSE4.2, POPCNT), the floor Windows 11 needs: VMX byte shuffles use SSSE3/SSE4.1.
    isa_builder
        .enable("nehalem")
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;
    let call_conv = isa.default_call_conv();

    let obj_builder = ObjectBuilder::new(
        isa,
        "xenrust_recompiled_game",
        cranelift_module::default_libcall_names(),
    )
    .map_err(|e| RecompError::Cranelift(e.to_string()))?;
    let mut module = ObjectModule::new(obj_builder);

    let helpers = declare_runtime_helpers(&mut module, call_conv)?;

    let mut fn_sig = Signature::new(call_conv);
    fn_sig.params.push(AbiParam::new(types::I64));

    // Select target functions (always including entry point and import thunks when capped).
    let selected_addrs: Vec<u32> = match opts.max_functions {
        Some(limit) => {
            let mut list: Vec<u32> = Vec::with_capacity(limit);
            if analysis.functions.contains_key(&xex.entry_point()) {
                list.push(xex.entry_point());
            }
            for &addr in analysis.functions.keys() {
                if list.len() >= limit {
                    break;
                }
                if addr != xex.entry_point() {
                    list.push(addr);
                }
            }
            list.sort_unstable();
            list
        }
        None => analysis.functions.keys().copied().collect(),
    };

    // Declare every selected function up front so direct `bl` calls bind natively.
    let mut known_funcs: BTreeMap<u32, FuncId> = BTreeMap::new();
    for &addr in &selected_addrs {
        let sym = format!("sub_{addr:08X}");
        let fid = module
            .declare_function(&sym, Linkage::Export, &fn_sig)
            .map_err(|e| RecompError::Cranelift(e.to_string()))?;
        known_funcs.insert(addr, fid);
    }

    let mut ctx = Context::new();
    let mut fb_ctx = FunctionBuilderContext::new();
    let mut total_stats = TranslateStats::default();
    let mut import_thunks_compiled = 0usize;
    let mut hooks_installed = 0usize;

    for &addr in &selected_addrs {
        let func_info = &analysis.functions[&addr];
        let fid = known_funcs[&addr];
        ctx.clear();
        ctx.func.signature = fn_sig.clone();

        {
            let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
            if let Some(&hook_id) = opts.hook_overrides.get(&addr) {
                translate_hook_stub(&mut module, &mut builder, helpers, hook_id);
                hooks_installed += 1;
            } else if let Some((lib_name, ord)) = analysis.import_thunks.get(&addr) {
                translate_import_thunk(
                    &mut module,
                    &mut builder,
                    helpers,
                    import_library_id(lib_name),
                    *ord,
                );
                import_thunks_compiled += 1;
            } else {
                let byte_len = func_info.end.saturating_sub(func_info.start) as usize;
                let code = xex.guest_slice(func_info.start, byte_len).unwrap_or(&[]);
                let st = translate_function(
                    &mut module,
                    &mut builder,
                    func_info,
                    code,
                    &known_funcs,
                    helpers,
                    opts.probes.contains(&addr),
                );
                total_stats.total_insns += st.total_insns;
                total_stats.native_insns += st.native_insns;
                total_stats.fallback_insns += st.fallback_insns;
            }
            builder.finalize(module.target_config());
        }

        module
            .define_function(fid, &mut ctx)
            .map_err(|e| RecompError::Cranelift(format!("at 0x{addr:08X}: {e}")))?;
    }

    // Emit static dispatch table: array of `[guest_addr: u32, pad: u32, fn_ptr: u64]` (16 B/entry).
    let table_id = module
        .declare_data("XENRUST_FUNC_TABLE", Linkage::Export, false, false)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;
    let mut table_data = DataDescription::new();
    let mut raw_table = vec![0u8; selected_addrs.len() * 16];
    for (i, &addr) in selected_addrs.iter().enumerate() {
        raw_table[i * 16..i * 16 + 4].copy_from_slice(&addr.to_le_bytes());
    }
    table_data.define(raw_table.into_boxed_slice());
    for (i, &addr) in selected_addrs.iter().enumerate() {
        let fid = known_funcs[&addr];
        let fref = module.declare_func_in_data(fid, &mut table_data);
        table_data.write_function_addr((i * 16 + 8) as u32, fref);
    }
    module
        .define_data(table_id, &table_data)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let count_id = module
        .declare_data("XENRUST_FUNC_COUNT", Linkage::Export, false, false)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;
    let mut count_data = DataDescription::new();
    count_data.define(
        (selected_addrs.len() as u64)
            .to_le_bytes()
            .to_vec()
            .into_boxed_slice(),
    );
    module
        .define_data(count_id, &count_data)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let entry_id = module
        .declare_data("XENRUST_ENTRY_POINT", Linkage::Export, false, false)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;
    let mut entry_data = DataDescription::new();
    entry_data.define(xex.entry_point().to_le_bytes().to_vec().into_boxed_slice());
    module
        .define_data(entry_id, &entry_data)
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let product = module.finish();
    let bytes = product
        .emit()
        .map_err(|e| RecompError::Cranelift(e.to_string()))?;

    let report = CompileReport {
        functions_compiled: selected_addrs.len(),
        import_thunks_compiled,
        hooks_installed,
        object_bytes: bytes.len(),
        stats: total_stats,
    };
    Ok((bytes, report))
}

/// Compiles `xex` and writes the native COFF `.obj` file to `out_obj_path`.
pub fn compile_to_object_file(
    xex: &XexImage,
    analysis: &BinaryAnalysis,
    out_obj_path: &Path,
    opts: &RecompileOptions,
) -> Result<CompileReport, RecompError> {
    if let Some(parent) = out_obj_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let (bytes, report) = compile_to_object_bytes(xex, analysis, opts)?;
    std::fs::write(out_obj_path, bytes)?;
    Ok(report)
}
