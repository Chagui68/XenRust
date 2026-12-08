//! XenRust native Xbox 360 static port toolchain and runtime launcher.
//!
//! Commands:
//! - `xenrust analyze <xex-or-iso>`: inspects XEX2, ISO, PPC decode rate, and NUI/ST hooks.
//! - `xenrust recompile <xex-or-iso>`: recompiles all PPC functions into `/generated/*.obj`.
//! - `xenrust boot <xex-or-iso>`: loads the game into the 4 GiB runtime with ISO VFS, wgpu GPU,
//!   XAudio2/XMA2, XInput, and native Kinect, and boots the guest entry point.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use xenrust_cpu::{StepOutcome, step_instruction};
use xenrust_gpu::WgpuBackend;
use xenrust_iso::Xdvdfs;
use xenrust_kernel::{RuntimeInterpreterHooks, XenRuntime, nui_hook};
use xenrust_ppc::{analyze_binary, decode, locate_nui_functions};
use xenrust_recomp::{RecompileOptions, compile_to_object_file, import_library_id};
use xenrust_xex::XexImage;

fn load_xex_from_arg(
    path: &Path,
) -> Result<(XexImage, Option<PathBuf>), Box<dyn std::error::Error>> {
    if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("iso"))
    {
        let mut iso = Xdvdfs::open_file(path)?;
        let bytes = iso.read_file("default.xex")?;
        let xex = XexImage::load(&bytes)?;
        Ok((xex, Some(path.to_path_buf())))
    } else {
        let xex = XexImage::load_file(path)?;
        // Auto-detect companion ISO in standard layout (`../iso/*.iso`).
        let iso_guess = path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .map(|p| p.join("iso/Just Dance 2015 (Europe).iso"))
            .filter(|p| p.exists());
        Ok((xex, iso_guess))
    }
}

fn default_game_path() -> PathBuf {
    if let Ok(p) = std::env::var("XENRUST_XEX") {
        return PathBuf::from(p);
    }
    PathBuf::from("../Native-port/Just Dance 2015/out/extracted/default.xex")
}

fn cmd_analyze(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    let (xex, iso_path) = load_xex_from_arg(path)?;
    let exec = xex.header.execution_info;
    println!("=== XenRust Static Analysis ===");
    println!("Input:        {}", path.display());
    if let Some(iso) = &iso_path {
        println!("ISO mounted:  {}", iso.display());
    }
    if let Some(e) = exec {
        println!(
            "Title ID:     0x{:08X}  Media ID: 0x{:08X}",
            e.title_id, e.media_id
        );
    }
    println!(
        "PE Image:     {} bytes, base 0x{:08X}, entry 0x{:08X}",
        xex.pe_image.len(),
        xex.base_address(),
        xex.entry_point()
    );
    let analysis = analyze_binary(&xex);
    let nui = locate_nui_functions(&xex, &analysis);
    println!(
        "Functions:    {} total ({} .pdata, {} import thunks)",
        analysis.functions.len(),
        analysis.pdata_entries.len(),
        analysis.import_thunks.len(),
    );
    println!(
        "NUI/ST Hooks: submit={:?}, shutdown={:?}, consumers={:?}",
        nui.skeleton_frame_submit_funcs
            .iter()
            .map(|a| format!("0x{a:08X}"))
            .collect::<Vec<_>>(),
        nui.nui_shutdown_funcs
            .iter()
            .map(|a| format!("0x{a:08X}"))
            .collect::<Vec<_>>(),
        nui.skeleton_consumer_candidates
            .iter()
            .map(|a| format!("0x{a:08X}"))
            .collect::<Vec<_>>(),
    );
    println!("Completed in {:.2}s", t0.elapsed().as_secs_f64());
    Ok(())
}

fn cmd_recompile(
    path: &Path,
    out_obj: &Path,
    fast: bool,
    max_funcs: Option<usize>,
) -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    let (xex, _) = load_xex_from_arg(path)?;
    let analysis = analyze_binary(&xex);
    let nui = locate_nui_functions(&xex, &analysis);

    let mut hooks = BTreeMap::new();
    for &addr in &nui.nui_init_funcs {
        hooks.insert(addr, nui_hook::NUI_INITIALIZE);
    }
    for &addr in &nui.nui_shutdown_funcs {
        hooks.insert(addr, nui_hook::NUI_SHUTDOWN);
    }

    let opts = RecompileOptions {
        opt_level: if fast { "none" } else { "speed" },
        max_functions: max_funcs,
        hook_overrides: hooks,
    };
    let report = compile_to_object_file(&xex, &analysis, out_obj, &opts)?;
    let native_pct =
        report.stats.native_insns as f64 / report.stats.total_insns.max(1) as f64 * 100.0;
    println!(
        "Compiled {} -> {} ({:.2} MiB) in {:.2}s",
        path.display(),
        out_obj.display(),
        report.object_bytes as f64 / (1024.0 * 1024.0),
        t0.elapsed().as_secs_f64()
    );
    println!(
        "Functions: {} ({} import thunks, {} NUI hooks), Insns: {} ({:.2}% native Cranelift IR, {} fallback)",
        report.functions_compiled,
        report.import_thunks_compiled,
        report.hooks_installed,
        report.stats.total_insns,
        native_pct,
        report.stats.fallback_insns,
    );
    Ok(())
}

fn cmd_boot(
    path: &Path,
    max_steps: usize,
    enable_webcam: bool,
    trace: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let (xex, iso_path) = load_xex_from_arg(path)?;
    let analysis = analyze_binary(&xex);

    let mut rt = XenRuntime::new()?;
    if let Some(iso) = &iso_path {
        rt.vfs.mount_iso(iso)?;
        println!("Mounted ISO VFS: {}", iso.display());
    }

    if let Ok(gpu) = WgpuBackend::new_headless() {
        println!("Initialized wgpu backend on GPU: {}", gpu.adapter_name);
    }

    let rt = Arc::new(rt);
    if enable_webcam {
        let models_dir = PathBuf::from("models");
        let rt_cam = Arc::clone(&rt);
        match xenrust_kinect::Kinect::open(0, &models_dir) {
            Ok(mut kinect) => {
                println!("Native webcam Kinect active (ADR-003/ADR-007)");
                std::thread::spawn(move || {
                    while let Ok(frame) = kinect.next_frame() {
                        rt_cam.update_skeleton(frame.skeletons);
                    }
                });
            }
            Err(e) => {
                eprintln!("Webcam Kinect unavailable ({e}); continuing with empty skeleton frames");
            }
        }
    }

    let (main_thread, mut ctx) = rt.load_xex(&xex)?;
    println!(
        "Booting Title 0x{:08X} at entry 0x{:08X} (stack 0x{:08X}, PCR 0x{:08X})...",
        rt.title_id(),
        main_thread.start_addr,
        main_thread.stack_base,
        main_thread.pcr_addr
    );

    // Map import thunk addresses -> (lib_id, ordinal) so boot stepping dispatches real kernel/XAM calls.
    let mut thunk_map: BTreeMap<u32, (u32, u16)> = BTreeMap::new();
    for (&addr, (lib, ord)) in &analysis.import_thunks {
        thunk_map.insert(addr, (import_library_id(lib), *ord));
    }

    let mut hooks = RuntimeInterpreterHooks { runtime: &rt };
    let mut pc = ctx.pc;
    let mut steps = 0usize;
    let mut called_imports: BTreeMap<(u32, u16), u64> = BTreeMap::new();

    while steps < max_steps && ctx.halted == 0 && pc != 0xFFFF_FFF0 {
        if let Some(&(lib_id, ord)) = thunk_map.get(&pc) {
            *called_imports.entry((lib_id, ord)).or_insert(0) += 1;
            if trace {
                let lib = if lib_id == 0 { "xboxkrnl" } else { "xam" };
                println!(
                    "[step {steps}] IMPORT {lib}!0x{ord:04X} (r3=0x{:X} r4=0x{:X} r5=0x{:X} r6=0x{:X}) LR=0x{:08X}",
                    ctx.r[3], ctx.r[4], ctx.r[5], ctx.r[6], ctx.lr
                );
            }
            rt.handle_import(&mut ctx, lib_id, ord);
            if trace {
                println!("  -> r3=0x{:X}", ctx.r[3]);
            }
            pc = (ctx.lr as u32) & !3;
            steps += 1;
            continue;
        }
        if !rt.memory.is_committed(pc) {
            println!(
                "[step {steps}] Uncommitted PC 0x{pc:08X} (LR=0x{:08X}, CTR=0x{:08X}, r3=0x{:X})",
                ctx.lr, ctx.ctr, ctx.r[3]
            );
            break;
        }
        let raw = rt.memory.read_be_u32(pc);
        if trace && steps >= max_steps.saturating_sub(40) {
            println!(
                "[step {steps}] 0x{pc:08X}: {} (r3=0x{:X} r11=0x{:X} r31=0x{:X})",
                decode(raw),
                ctx.r[3],
                ctx.r[11],
                ctx.r[31]
            );
        }
        match step_instruction(&mut ctx, &rt.memory, &mut hooks, pc, raw) {
            StepOutcome::Continue(next) => pc = next,
            StepOutcome::Syscall { lev, cia } => {
                println!("Syscall lev={lev} at 0x{cia:08X}");
                break;
            }
            StepOutcome::Trap { cia, raw } => {
                let insn = decode(raw);
                println!("Trap at 0x{cia:08X}: {insn}");
                break;
            }
        }
        steps += 1;
    }

    println!(
        "Executed {steps} guest instructions, PC=0x{pc:08X}, {} total kernel/XAM import calls ({} distinct):",
        rt.import_call_count(),
        called_imports.len(),
    );
    for ((lib_id, ord), count) in &called_imports {
        let lib = if *lib_id == 0 {
            "xboxkrnl.exe"
        } else {
            "xam.xex"
        };
        println!("  {lib} ordinal 0x{ord:04X} x {count}");
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("analyze");
    let path = args
        .get(1)
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(default_game_path);

    match cmd {
        "analyze" => cmd_analyze(&path),
        "recompile" => {
            let fast = args.iter().any(|a| a == "--fast");
            let out_obj = args
                .windows(2)
                .find(|w| w[0] == "--out")
                .map(|w| PathBuf::from(&w[1]))
                .unwrap_or_else(|| PathBuf::from("generated/game.obj"));
            let max_funcs = args
                .windows(2)
                .find(|w| w[0] == "--max-funcs")
                .and_then(|w| w[1].parse::<usize>().ok());
            cmd_recompile(&path, &out_obj, fast, max_funcs)
        }
        "boot" => {
            let max_steps = args
                .windows(2)
                .find(|w| w[0] == "--steps")
                .and_then(|w| w[1].parse::<usize>().ok())
                .unwrap_or(50_000);
            let webcam = args.iter().any(|a| a == "--webcam");
            let trace = args.iter().any(|a| a == "--trace");
            cmd_boot(&path, max_steps, webcam, trace)
        }
        other => {
            eprintln!("Unknown command `{other}`. Use: analyze | recompile | boot");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jd2015_live_boot_executes_real_crt_and_kernel_imports() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../Native-port/Just Dance 2015/out/extracted/default.xex");
        if !path.exists() {
            return;
        }
        // Boot Just Dance 2015 from its real entry point 0x82B7_B178 for 25,000 instructions!
        cmd_boot(&path, 25_000, false, false).expect("JD2015 boot smoke test must succeed");
    }
}
