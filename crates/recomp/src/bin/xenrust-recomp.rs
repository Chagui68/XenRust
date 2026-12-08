//! CLI tool to statically recompile an Xbox 360 XEX2 game executable into a native x86-64
//! COFF object file under `/generated/` (outside git, per ADR-005 / ADR-010).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use xenrust_ppc::{analyze_binary, locate_nui_functions};
use xenrust_recomp::{RecompileOptions, compile_to_object_file};
use xenrust_xex::XexImage;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let xex_path = args
        .first()
        .map(PathBuf::from)
        .or_else(|| std::env::var("XENRUST_XEX").ok().map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from("../Native-port/Just Dance 2015/out/extracted/default.xex")
        });
    let out_path = args
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("generated/game.obj"));
    let opt_level = if args.iter().any(|a| a == "--fast") {
        "none"
    } else {
        "speed"
    };

    let t0 = Instant::now();
    println!("Loading XEX2: {}", xex_path.display());
    let xex = XexImage::load_file(&xex_path)?;
    println!(
        "Loaded PE image ({} bytes, base 0x{:08X}, entry 0x{:08X})",
        xex.pe_image.len(),
        xex.base_address(),
        xex.entry_point()
    );

    let analysis = analyze_binary(&xex);
    let nui = locate_nui_functions(&xex, &analysis);
    println!(
        "Analyzed {} functions ({} .pdata, {} import thunks), NUI submit={:?}",
        analysis.functions.len(),
        analysis.pdata_entries.len(),
        analysis.import_thunks.len(),
        nui.skeleton_frame_submit_funcs
            .iter()
            .map(|a| format!("0x{a:08X}"))
            .collect::<Vec<_>>()
    );

    let opts = RecompileOptions {
        opt_level,
        max_functions: None,
        hook_overrides: BTreeMap::new(),
        ..Default::default()
    };
    let report = compile_to_object_file(&xex, &analysis, &out_path, &opts)?;
    let native_pct =
        report.stats.native_insns as f64 / report.stats.total_insns.max(1) as f64 * 100.0;
    println!(
        "Wrote {} ({:.2} MiB) in {:.2}s: {} functions ({} thunks, {} hooks), {} insns ({:.2}% native IR, {} fallback)",
        out_path.display(),
        report.object_bytes as f64 / (1024.0 * 1024.0),
        t0.elapsed().as_secs_f64(),
        report.functions_compiled,
        report.import_thunks_compiled,
        report.hooks_installed,
        report.stats.total_insns,
        native_pct,
        report.stats.fallback_insns,
    );
    Ok(())
}
